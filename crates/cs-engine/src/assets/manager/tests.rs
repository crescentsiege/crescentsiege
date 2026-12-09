use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    sync::atomic::{AtomicUsize, Ordering},
};

use cs_pack_core::{
    BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, ReleaseIdentity,
    ReleaseManifest, ReleasePackage,
};
use semver::Version;
use time::OffsetDateTime;

use super::*;
use crate::tasks::{CompletionSource, TaskPool};

/// An in-memory release of synthetic assets, counting its reads.
#[derive(Default)]
pub(crate) struct Synthetic {
    assets: BTreeMap<AssetId, (AssetKind, Vec<u8>)>,
    reads: AtomicUsize,
}

impl Synthetic {
    pub(crate) fn with(mut self, id: &str, kind: AssetKind, bytes: &[u8]) -> Self {
        self.assets.insert(id.parse().unwrap(), (kind, bytes.to_vec()));
        self
    }

    pub(crate) fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl AssetSource for Synthetic {
    fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
        let (kind, bytes) = self
            .assets
            .get(id)
            .ok_or_else(|| Failure::new(Reason::Missing, format!("{id} is not in the release")))?;
        Ok(Resolved {
            kind: Some(*kind),
            size: Some(bytes.len() as u64),
        })
    }

    fn read_asset(&self, id: &AssetId, _max_bytes: u64) -> Result<Vec<u8>, Failure> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.assets
            .get(id)
            .map(|(_, bytes)| bytes.clone())
            .ok_or_else(|| Failure::new(Reason::Read, format!("{id} went away")))
    }
}

/// Text assets, charged their length; `bad` is refused and `panic` panics.
fn text() -> Reader<String> {
    Reader::new(|_, bytes| {
        if bytes == b"panic" {
            panic!("the reader panicked");
        }
        let value = String::from_utf8(bytes).map_err(|error| error.to_string())?;
        if value == "bad" {
            return Err("not a valid text".into());
        }
        let charge = value.len() as u64;
        Ok(Prepared { value, charge })
    })
}

fn id(text: &str) -> AssetId {
    text.parse().unwrap()
}

fn request(asset: &str, kind: AssetKind) -> Request {
    Request::new(id(asset), kind, TaskClass::Normal)
}

/// A manager with the default limits over `source` on a pool with no threads.
fn manager(source: Synthetic) -> (TaskPool, AssetManager, Arc<Synthetic>) {
    manager_with(source, AssetConfig::default())
}

fn manager_with(source: Synthetic, config: AssetConfig) -> (TaskPool, AssetManager, Arc<Synthetic>) {
    let pool = TaskPool::stepped(2);
    let assets = AssetManager::with_config(pool.sender(), config);
    let source = Arc::new(source);
    assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
    (pool, assets, source)
}

/// Runs every stage, then F3: what the host does between frames and at F3. The frame time stays where the last F3
/// left it.
fn settle(pool: &TaskPool, assets: &AssetManager) {
    settle_at(pool, assets, Duration::ZERO);
}

/// [`settle`] with F3 at `now`.
fn settle_at(pool: &TaskPool, assets: &AssetManager, now: Duration) {
    while pool.step() {}
    drain(pool, assets);
    f3(assets, now);
}

fn f3(assets: &AssetManager, now: Duration) {
    assets.apply(now, Duration::from_secs(60));
}

fn secs(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds)
}

fn drain(pool: &TaskPool, assets: &AssetManager) {
    while let Some(completion) = pool.try_next() {
        assert!(assets.accept(completion).is_none(), "only asset loads run here");
    }
}

/// ENG-050, ENG-054: requests for the same ID and kind share one entry and one load; another kind, or another ID
/// with the same bytes, has its own.
#[test]
fn eng_050_requests_for_the_same_id_and_kind_share_one_entry() {
    let (pool, assets, source) = manager(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"alpha")
            .with("raw/b.txt", AssetKind::Raw, b"alpha"),
    );
    let first = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let second = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let other = assets.request(request("raw/b.txt", AssetKind::Raw), &text());
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Queued), 2);
    settle(&pool, &assets);
    assert_eq!(source.reads(), 2, "one load per entry");
    let (first, second, other) = (first.get().unwrap(), second.get().unwrap(), other.get().unwrap());
    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&first, &other));
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Ready), 2);
}

/// ENG-050, ENG-055: a request whose kind differs from the manifest's fails at once with `kind`, and does not load.
#[test]
fn eng_050_a_kind_other_than_the_manifests_fails_with_kind() {
    let (pool, assets, source) = manager(Synthetic::default().with("raw/a.txt", AssetKind::Raw, b"alpha"));
    let wrong = assets.request(request("raw/a.txt", AssetKind::Sound), &text());
    assert_eq!(wrong.state(), AssetState::Failed);
    let failure = wrong.failure().unwrap();
    assert_eq!(failure.reason, Reason::Kind);
    assert!(failure.detail.contains("is raw, expected sound"), "{failure}");
    settle(&pool, &assets);
    assert_eq!(source.reads(), 0);
    let stats = assets.stats();
    assert_eq!(stats.failures(Reason::Kind), 1);
    assert_eq!(stats.entries(AssetKind::Sound, AssetState::Failed), 1);
    // The entry of the right kind is another entry, and loads.
    let right = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(right.get().as_deref().map(String::as_str), Some("alpha"));
}

/// ENG-051, ENG-052: an entry is `queued` until its read starts, `loading` from the F3 after that, and `ready` or
/// `failed` from the F3 that applies its result; each F3 lists the changes since the one before, and nothing
/// changes between them.
#[test]
fn eng_051_states_move_from_queued_to_loading_to_ready_or_failed_at_f3() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/good.txt", AssetKind::Raw, b"fine")
            .with("raw/bad.txt", AssetKind::Raw, b"bad"),
    );
    let good = assets.request(request("raw/good.txt", AssetKind::Raw), &text());
    let bad = assets.request(request("raw/bad.txt", AssetKind::Raw), &text());
    let finished = Arc::new(Mutex::new(Vec::new()));
    for handle in [&good, &bad] {
        let finished = Arc::clone(&finished);
        handle.on_finish(move |result| finished.lock().unwrap().push(result.map(|text| (*text).clone())));
    }
    assert_eq!(
        (good.state(), bad.state()),
        (AssetState::Queued, AssetState::Queued)
    );

    // The good read runs on a worker; the state changes at the next F3, which lists the change.
    assert!(pool.step());
    assert_eq!(good.state(), AssetState::Queued);
    f3(&assets, Duration::ZERO);
    assert_eq!(
        (good.state(), bad.state()),
        (AssetState::Loading, AssetState::Queued)
    );
    let change = |asset: &str, state| Change {
        id: id(asset),
        kind: AssetKind::Raw,
        state,
    };
    assert_eq!(assets.changed(), [change("raw/good.txt", AssetState::Loading)]);

    // The good load is prepared and the bad read starts; the result waits for F3.
    assert!(pool.step() && pool.step());
    drain(&pool, &assets);
    assert_eq!(good.state(), AssetState::Loading);
    assert!(finished.lock().unwrap().is_empty(), "nothing finishes before F3");
    f3(&assets, Duration::ZERO);
    assert_eq!(
        (good.state(), bad.state()),
        (AssetState::Ready, AssetState::Loading)
    );
    assert_eq!(
        assets.changed(),
        [
            change("raw/bad.txt", AssetState::Loading),
            change("raw/good.txt", AssetState::Ready)
        ]
    );
    assert_eq!(*finished.lock().unwrap(), [Ok("fine".to_owned())]);

    // The reader refuses the bad bytes.
    assert!(pool.step());
    drain(&pool, &assets);
    f3(&assets, Duration::ZERO);
    assert_eq!(bad.state(), AssetState::Failed);
    assert_eq!(assets.changed(), [change("raw/bad.txt", AssetState::Failed)]);
    assert_eq!(bad.failure().unwrap().reason, Reason::Invalid);
    assert!(bad.failure().unwrap().detail.contains("not a valid text"));
    assert_eq!(
        *finished.lock().unwrap(),
        [Ok("fine".to_owned()), Err(bad.failure().unwrap().clone())]
    );
    // A handle that asks after the entry finished is told at once.
    let late = Arc::new(Mutex::new(None));
    let told = Arc::clone(&late);
    good.on_finish(move |result| *told.lock().unwrap() = Some(result.map(|text| (*text).clone())));
    assert_eq!(*late.lock().unwrap(), Some(Ok("fine".to_owned())));
    // An F3 with nothing new lists nothing.
    f3(&assets, Duration::ZERO);
    assert!(assets.changed().is_empty());
    let stats = assets.stats();
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Ready), 1);
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Failed), 1);
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Loading), 0);
}

/// ENG-050, ENG-046, ENG-057: dropping the last handle makes the entry unreferenced; a request before the next F3
/// takes it back without loading again; with no keep time an unreferenced entry is released at the next F3 (a load
/// not yet ready is cancelled), so the next request loads again.
#[test]
fn eng_050_dropping_the_last_handle_makes_the_entry_unreferenced() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"alpha")
            .with("raw/c.txt", AssetKind::Raw, b"gamma"),
        AssetConfig::default().with_keep(Duration::ZERO),
    );
    let a = id("raw/a.txt");
    let first = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let copy = first.clone();
    settle(&pool, &assets);
    drop(first);
    assert!(
        !assets.is_unreferenced(&a, AssetKind::Raw),
        "a clone still holds it"
    );
    drop(copy);
    assert!(assets.is_unreferenced(&a, AssetKind::Raw));

    let again = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    assert!(!assets.is_unreferenced(&a, AssetKind::Raw));
    assert_eq!(again.state(), AssetState::Ready, "taken back without a load");
    settle(&pool, &assets);
    assert_eq!(source.reads(), 1);

    drop(again);
    assert!(assets.contains(&a, AssetKind::Raw), "released at F3");
    settle(&pool, &assets);
    assert!(!assets.contains(&a, AssetKind::Raw));
    let reloaded = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    assert_eq!(reloaded.state(), AssetState::Queued);
    settle(&pool, &assets);
    assert_eq!(source.reads(), 2);

    // A load whose last handle goes before it is ready is cancelled at F3: its read never runs.
    let c = assets.request(request("raw/c.txt", AssetKind::Raw), &text());
    drop(c);
    f3(&assets, Duration::ZERO);
    settle(&pool, &assets);
    assert_eq!(source.reads(), 2);
    assert!(!assets.contains(&id("raw/c.txt"), AssetKind::Raw));
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Queued), 0);
}

/// ENG-055, ENG-121: failures are counted per reason, every failure of an ID included; the last 32 failed IDs are
/// kept, oldest first, an ID failing again moving to the end. A panicking reader fails `internal`, a source error
/// keeps its reason, and a release-less manager fails `missing`.
#[test]
fn eng_055_failures_are_counted_by_reason_and_the_last_32_ids_are_kept() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/panic.txt", AssetKind::Raw, b"panic")
            .with("raw/bad.txt", AssetKind::Raw, b"bad"),
    );
    let missing: Vec<String> = (0..40)
        .map(|index| format!("raw/missing-{index:02}.txt"))
        .collect();
    for asset in &missing {
        let handle = assets.request(request(asset, AssetKind::Raw), &text());
        assert_eq!(handle.failure().unwrap().reason, Reason::Missing);
    }
    let stats = assets.stats();
    assert_eq!(stats.failures(Reason::Missing), 40);
    let expected: Vec<AssetId> = missing.iter().skip(8).map(|asset| id(asset)).collect();
    assert_eq!(stats.failed_ids(), expected);

    let panics = assets.request(request("raw/panic.txt", AssetKind::Raw), &text());
    let bad = assets.request(request("raw/bad.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(panics.failure().unwrap().reason, Reason::Internal);
    assert_eq!(bad.failure().unwrap().reason, Reason::Invalid);
    // An ID that fails again, once its failed entry is released, is counted again and moves to the end.
    let again = assets.request(request(&missing[39], AssetKind::Raw), &text());
    assert_eq!(again.state(), AssetState::Failed);
    let stats = assets.stats();
    assert_eq!(stats.failures(Reason::Missing), 41);
    assert_eq!(stats.failures(Reason::Internal), 1);
    assert_eq!(stats.failures(Reason::Invalid), 1);
    assert_eq!(stats.failed_ids().len(), FAILED_IDS);
    assert_eq!(
        stats.failed_ids()[FAILED_IDS - 3..],
        [id("raw/panic.txt"), id("raw/bad.txt"), id(&missing[39])]
    );
    assert_eq!(stats.failed_ids()[0], id(&missing[10]));

    let unmounted = AssetManager::new(pool.sender());
    let handle = unmounted.request(request("raw/bad.txt", AssetKind::Raw), &text());
    assert_eq!(handle.failure().unwrap().reason, Reason::Missing);
}

/// ENG-060, ENG-121: a ready entry's charge counts against its kind's budget, as charge and referenced charge;
/// unreferenced, it leaves the referenced charge, and released, the charge.
#[test]
fn eng_060_charges_go_to_the_kinds_budget() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("sound/a.flac", AssetKind::Sound, b"twelve bytes")
            .with("music/a.flac", AssetKind::Music, b"seven b")
            .with("meshes/a.glb", AssetKind::Part, b"four"),
    );
    let sound = assets.request(request("sound/a.flac", AssetKind::Sound), &text());
    let music = assets.request(request("music/a.flac", AssetKind::Music), &text());
    let part = assets.request(request("meshes/a.glb", AssetKind::Part), &text());
    assert_eq!(
        assets.stats().charge(Budget::Sound),
        Charge::default(),
        "charged when ready"
    );
    settle(&pool, &assets);
    let stats = assets.stats();
    let both = |bytes| Charge {
        charge: bytes,
        referenced: bytes,
    };
    assert_eq!(stats.charge(Budget::Sound), both(12));
    assert_eq!(stats.charge(Budget::Stream), both(7));
    assert_eq!(stats.charge(Budget::Mesh), both(4));
    for budget in [Budget::Texture, Budget::Character, Budget::Data, Budget::Renderer] {
        assert_eq!(stats.charge(budget), Charge::default(), "{}", budget.name());
    }
    drop(sound);
    assert_eq!(
        assets.stats().charge(Budget::Sound),
        Charge {
            charge: 12,
            referenced: 0
        }
    );
    settle_at(&pool, &assets, AssetConfig::DEFAULT_KEEP);
    assert_eq!(assets.stats().charge(Budget::Sound), Charge::default());
    assert_eq!(assets.stats().charge(Budget::Stream), both(7));
    drop((music, part));
}

/// ENG-060: each kind's budget, as the spec's table gives it.
#[test]
fn eng_060_each_kind_counts_against_its_budget() {
    use AssetKind::*;
    for (kinds, budget) in [
        (&[Texture][..], Budget::Texture),
        (&[Mesh, Part], Budget::Mesh),
        (&[Skeleton, Animation, Character, Plug], Budget::Character),
        (&[Terrain], Budget::Terrain),
        (&[Zone], Budget::Zone),
        (&[Effect], Budget::Effect),
        (&[Sound], Budget::Sound),
        (&[Music], Budget::Stream),
        (&[Layout, Font], Budget::Ui),
        (&[Table, Strings, Profile, Script, Environment, Raw], Budget::Data),
    ] {
        for kind in kinds {
            assert_eq!(Budget::for_kind(*kind), budget, "{kind}");
        }
    }
    for (index, kind) in KINDS.iter().enumerate() {
        assert_eq!(kind_index(*kind), index);
    }
}

fn resolve_package(store: &BlobStore, builder: PackageBuilder<'_>) -> Resolver {
    let (manifest, manifest_hash) = builder.build().unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "synthetic".parse().unwrap(),
            channel: Channel::default(),
            release: NonZeroU64::MIN,
        },
        OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash,
        }],
        ClientVersions {
            minimum: Version::new(0, 0, 0),
            recommended: Version::new(0, 0, 0),
        },
    )
    .unwrap();
    Resolver::resolve(&release, store, &crate::assets::supported_formats()).unwrap()
}

/// ENG-052, ENG-055: through a mounted release, a load reads and verifies the stored blob on a worker; a blob that
/// is gone fails `read`, one whose bytes are not the manifest's fails `hash`, a server-only asset is `missing`, and
/// an asset over the largest asset read fails `limit` without a read (Q-1657).
#[test]
fn eng_052_055_a_release_load_reads_and_verifies_the_stored_blob() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let mut builder = PackageBuilder::new(&store, "test.manager".parse().unwrap(), Version::new(1, 0, 0));
    let bodies: Vec<(String, Vec<u8>, Role)> = vec![
        ("raw/kept.txt".into(), (0..64).collect(), Role::Client),
        ("raw/gone.txt".into(), (64..128).collect(), Role::Client),
        ("raw/damaged.txt".into(), (128..192).collect(), Role::Client),
        ("raw/server.txt".into(), b"server".to_vec(), Role::Server),
        ("raw/large.txt".into(), vec![b'x'; 100], Role::Client),
    ];
    for (asset, bytes, role) in &bodies {
        builder
            .add_asset(PackageAsset {
                id: id(asset),
                kind: AssetKind::Raw,
                role: *role,
                bytes,
                format: 1,
                already_compressed: false,
            })
            .unwrap();
    }
    let resolver = Arc::new(resolve_package(&store, builder));
    let blob = |asset: &str| store.blob_path(resolver.get(&id(asset)).unwrap().entry().hash);
    std::fs::remove_file(blob("raw/gone.txt")).unwrap();
    // Another blob's stored bytes in the damaged one's place: a valid frame of the same size with other contents.
    std::fs::copy(blob("raw/kept.txt"), blob("raw/damaged.txt")).unwrap();

    let pool = TaskPool::stepped(1);
    let assets = AssetManager::with_config(pool.sender(), AssetConfig::default().with_max_asset_bytes(64));
    assets.set_source(Arc::new(ReleaseSource(Arc::clone(&resolver))));
    let bytes = Reader::new(|_, bytes: Vec<u8>| {
        let charge = bytes.len() as u64;
        Ok(Prepared { value: bytes, charge })
    });
    let load = |asset: &str| assets.request(request(asset, AssetKind::Raw), &bytes);
    let handles: Vec<_> = [
        "raw/kept.txt",
        "raw/gone.txt",
        "raw/damaged.txt",
        "raw/server.txt",
        "raw/large.txt",
    ]
    .into_iter()
    .map(load)
    .collect();
    settle(&pool, &assets);
    assert_eq!(handles[0].get().as_deref(), Some(&bodies[0].1));
    let reasons: Vec<_> = handles
        .iter()
        .skip(1)
        .map(|handle| handle.failure().map(|failure| failure.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            Some(Reason::Read),
            Some(Reason::Hash),
            Some(Reason::Missing),
            Some(Reason::Limit)
        ]
    );
}

/// ENG-055: each release read error's reason.
#[test]
fn eng_055_release_read_errors_map_to_their_reasons() {
    use cs_pack_core::{BlobHash, Error, Limit};

    let asset = id("raw/a.txt");
    let blob = |source| ReadAssetError::Blob {
        asset: asset.clone(),
        package: "test.manager".parse().unwrap(),
        source,
    };
    let hash = BlobHash::digest(b"a");
    for (error, reason) in [
        (ReadAssetError::NotFound(asset.clone()), Reason::Missing),
        (blob(Error::Io(std::io::Error::other("disk"))), Reason::Read),
        (
            blob(Error::LimitExceeded {
                limit: Limit::AssetSize,
                actual: 2,
                maximum: 1,
            }),
            Reason::Limit,
        ),
        (
            blob(Error::SizeMismatch {
                expected: 1,
                actual: 2,
            }),
            Reason::Size,
        ),
        (
            blob(Error::StoredSizeMismatch {
                expected: 1,
                actual: 2,
            }),
            Reason::Size,
        ),
        (
            blob(Error::HashMismatch {
                expected: hash,
                actual: hash,
            }),
            Reason::Hash,
        ),
        (blob(Error::InvalidFrame("frame")), Reason::Hash),
    ] {
        assert_eq!(read_failure(&asset, error).reason, reason);
    }
}

/// ENG-061: each budget's default size, adding up to 4,000 MiB; the statistics report the manager's sizes.
#[test]
fn eng_061_budgets_have_the_spec_defaults_and_reach_the_statistics() {
    let defaults = AssetConfig::default();
    let mib: Vec<(&str, u64)> = Budget::ALL
        .iter()
        .map(|budget| (budget.name(), defaults.budget(*budget) / MIB))
        .collect();
    assert_eq!(
        mib,
        [
            ("texture", 1_536),
            ("mesh", 512),
            ("character", 256),
            ("terrain", 256),
            ("zone", 128),
            ("effect", 128),
            ("sound", 256),
            ("stream", 32),
            ("ui", 128),
            ("data", 256),
            ("renderer", 512),
        ]
    );
    assert_eq!(mib.iter().map(|(_, size)| size).sum::<u64>(), 4_000);
    assert_eq!(defaults.keep(), Duration::from_secs(10));
    assert_eq!(defaults.max_entries(), 131_072);

    let config = AssetConfig::default().with_budget(Budget::Sound, 1_234);
    let (_pool, assets, _) = manager_with(Synthetic::default(), config);
    let stats = assets.stats();
    assert_eq!(stats.budget(Budget::Sound), 1_234);
    assert_eq!(stats.budget(Budget::Texture), 1_536 * MIB);
    assert_eq!(AssetStats::default().budget(Budget::Stream), 32 * MIB);
}

/// ENG-062, ENG-057: an unreferenced entry stays for `assets.keep_s` from the F3 that finds it unreferenced and is
/// released at the first F3 after that; the next request loads it again. A failed entry has no keep time.
#[test]
fn eng_062_an_unreferenced_entry_stays_for_its_keep_time_then_is_released() {
    let (pool, assets, source) = manager(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"alpha")
            .with("raw/bad.txt", AssetKind::Raw, b"bad"),
    );
    let a = id("raw/a.txt");
    let handle = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let bad = assets.request(request("raw/bad.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(bad.state(), AssetState::Failed);
    drop((handle, bad));
    f3(&assets, secs(1.0));
    assert!(assets.is_unreferenced(&a, AssetKind::Raw));
    assert!(
        !assets.contains(&id("raw/bad.txt"), AssetKind::Raw),
        "a failed entry goes at the F3 that finds it unreferenced"
    );
    f3(&assets, secs(10.999));
    assert!(assets.contains(&a, AssetKind::Raw), "kept for 10 s");
    assert_eq!(assets.stats().charge(Budget::Data).charge, 5);
    f3(&assets, secs(11.0));
    assert!(
        !assets.contains(&a, AssetKind::Raw),
        "released when the keep time ends"
    );
    assert_eq!(assets.stats().charge(Budget::Data), Charge::default());
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Ready), 0);
    assert_eq!(assets.stats().evictions(), 0, "an ended keep time is no eviction");

    let again = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    assert_eq!(again.state(), AssetState::Queued);
    settle_at(&pool, &assets, secs(12.0));
    assert_eq!(source.reads(), 3, "loaded again");

    // `assets.keep_s` = 0 keeps nothing past the next F3.
    let (pool, assets, _) = manager_with(
        Synthetic::default().with("raw/a.txt", AssetKind::Raw, b"alpha"),
        AssetConfig::default().with_keep(Duration::ZERO),
    );
    drop(assets.request(request("raw/a.txt", AssetKind::Raw), &text()));
    settle(&pool, &assets);
    assert!(!assets.contains(&a, AssetKind::Raw));
}

/// ENG-057, Q-1654: a failed `sound` entry keeps `assets.keep_s` like a ready one. A request in that time takes the
/// failed entry back, failed at once and without loading again; only a request after the keep time tries again, so a
/// broken sound is tried at most once per keep time. A failed entry of another kind has no keep time. Releasing every
/// unreferenced entry (ENG-075, ENG-076) releases a kept failed sound too.
#[test]
fn eng_057_a_failed_sound_entry_is_tried_again_only_after_its_keep_time() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("sound/bad.flac", AssetKind::Sound, b"bad")
            .with("raw/bad.txt", AssetKind::Raw, b"bad"),
        AssetConfig::default().with_keep(Duration::from_secs(10)),
    );
    let sound_id = id("sound/bad.flac");
    let sound = || Request::new(id("sound/bad.flac"), AssetKind::Sound, TaskClass::High);
    let bad = assets.request(sound(), &text());
    let raw = assets.request(request("raw/bad.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(bad.state(), AssetState::Failed);
    assert_eq!(raw.state(), AssetState::Failed);
    assert_eq!(source.reads(), 2);
    drop((bad, raw));
    f3(&assets, secs(1.0));
    assert!(
        !assets.contains(&id("raw/bad.txt"), AssetKind::Raw),
        "a failed entry of another kind goes at the F3 that finds it unreferenced"
    );
    assert!(
        assets.contains(&sound_id, AssetKind::Sound),
        "a failed sound is kept"
    );

    // Within the keep time: failed at once, from the kept entry, with no new load and no new failure.
    let again = assets.request(sound(), &text());
    assert_eq!(again.state(), AssetState::Failed);
    assert_eq!(
        again.failure().map(|failure| failure.reason),
        Some(Reason::Invalid)
    );
    drop(again);
    settle_at(&pool, &assets, secs(5.0));
    assert_eq!(source.reads(), 2, "not tried again within its keep time");
    assert_eq!(assets.stats().failures(Reason::Invalid), 2);

    // Unreferenced again as of the F3 at 5 s: kept until 15 s.
    f3(&assets, secs(14.999));
    assert!(assets.contains(&sound_id, AssetKind::Sound));
    f3(&assets, secs(15.0));
    assert!(
        !assets.contains(&sound_id, AssetKind::Sound),
        "released when its keep time ends"
    );
    let retry = assets.request(sound(), &text());
    assert_eq!(
        retry.state(),
        AssetState::Queued,
        "tried again after its keep time"
    );
    settle_at(&pool, &assets, secs(16.0));
    assert_eq!(retry.state(), AssetState::Failed);
    assert_eq!(source.reads(), 3);
    assert_eq!(assets.stats().failures(Reason::Invalid), 3);

    // ENG-075, ENG-076: a zone change releases every unreferenced entry at once, a kept failed sound included, so the
    // next request tries again whatever is left of the keep time.
    drop(retry);
    f3(&assets, secs(17.0));
    assert!(assets.contains(&sound_id, AssetKind::Sound));
    assert_eq!(assets.release_unreferenced(), 1);
    assert!(!assets.contains(&sound_id, AssetKind::Sound));
    let after = assets.request(sound(), &text());
    assert_eq!(after.state(), AssetState::Queued, "tried again after the release");
}

/// ENG-062: a request within the keep time takes the entry back without reloading, and its keep time starts again
/// when it is next unreferenced; a longer keep asked by a holder of the span wins over `assets.keep_s`.
#[test]
fn eng_062_a_request_within_the_keep_time_takes_the_entry_back_without_reloading() {
    let (pool, assets, source) = manager(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"alpha")
            .with("raw/b.txt", AssetKind::Raw, b"beta"),
    );
    let a = id("raw/a.txt");
    drop(assets.request(request("raw/a.txt", AssetKind::Raw), &text()));
    settle_at(&pool, &assets, secs(1.0));
    assert!(assets.is_unreferenced(&a, AssetKind::Raw));
    f3(&assets, secs(9.0));
    let back = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    assert_eq!(back.state(), AssetState::Ready, "taken back ready");
    assert_eq!(back.get().as_deref().map(String::as_str), Some("alpha"));
    settle_at(&pool, &assets, secs(12.0));
    assert_eq!(source.reads(), 1, "no reload");
    assert_eq!(
        assets.stats().charge(Budget::Data),
        Charge {
            charge: 5,
            referenced: 5
        }
    );
    drop(back);
    f3(&assets, secs(13.0));
    f3(&assets, secs(22.9));
    assert!(
        assets.contains(&a, AssetKind::Raw),
        "kept 10 s from the second drop"
    );
    f3(&assets, secs(23.0));
    assert!(!assets.contains(&a, AssetKind::Raw));

    // Two holders, one asking for 30 s: the longest asked wins.
    let short = assets.request(request("raw/b.txt", AssetKind::Raw), &text());
    let long = assets.request(
        request("raw/b.txt", AssetKind::Raw).keep_for(Duration::from_secs(30)),
        &text(),
    );
    settle_at(&pool, &assets, secs(30.0));
    drop((long, short));
    f3(&assets, secs(31.0));
    f3(&assets, secs(60.9));
    assert!(assets.contains(&id("raw/b.txt"), AssetKind::Raw), "kept 30 s");
    f3(&assets, secs(61.0));
    assert!(!assets.contains(&id("raw/b.txt"), AssetKind::Raw));
}

/// ENG-064: when a kind's charge exceeds its budget, its unreferenced entries are released at once, the longest
/// unreferenced first and whatever their keep times, until it is within budget or none remain; referenced entries
/// stay, and other budgets' entries are untouched.
#[test]
fn eng_064_eviction_releases_the_longest_unreferenced_first_until_within_budget() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"aaa")
            .with("raw/b.txt", AssetKind::Raw, b"bbb")
            .with("raw/c.txt", AssetKind::Raw, b"ccc")
            .with("raw/d.txt", AssetKind::Raw, b"ddd")
            .with("raw/e.txt", AssetKind::Raw, b"eeeee")
            .with("sound/s.flac", AssetKind::Sound, b"sound"),
        AssetConfig::default()
            .with_keep(Duration::from_secs(600))
            .with_budget(Budget::Data, 10)
            .with_budget(Budget::Sound, 1),
    );
    let load = |asset: &str, kind| assets.request(request(asset, kind), &text());
    let (a, b, c) = (
        load("raw/a.txt", AssetKind::Raw),
        load("raw/b.txt", AssetKind::Raw),
        load("raw/c.txt", AssetKind::Raw),
    );
    drop(load("sound/s.flac", AssetKind::Sound));
    settle(&pool, &assets);
    assert_eq!(assets.stats().charge(Budget::Data).charge, 9);
    drop(b);
    f3(&assets, secs(1.0));
    drop(a);
    f3(&assets, secs(2.0));
    assert_eq!(
        assets.stats().evictions(),
        1,
        "the sound alone was over its budget"
    );

    // 12 bytes: b, unreferenced longest, goes; 9 fit, so a stays.
    let d = load("raw/d.txt", AssetKind::Raw);
    settle_at(&pool, &assets, secs(3.0));
    let present = |asset: &str| assets.contains(&id(asset), AssetKind::Raw);
    assert!(!present("raw/b.txt") && present("raw/a.txt"));
    assert_eq!(assets.stats().charge(Budget::Data).charge, 9);
    assert_eq!(assets.stats().evictions(), 2);

    // 14 bytes: a goes, and with none unreferenced left the referenced 11 stay over budget.
    let e = load("raw/e.txt", AssetKind::Raw);
    settle_at(&pool, &assets, secs(4.0));
    assert!(!present("raw/a.txt"));
    assert!(present("raw/c.txt") && present("raw/d.txt") && present("raw/e.txt"));
    let stats = assets.stats();
    assert_eq!(
        stats.charge(Budget::Data),
        Charge {
            charge: 11,
            referenced: 11
        }
    );
    assert_eq!(stats.evictions(), 3);
    assert_eq!(source.reads(), 6);
    drop((c, d, e));
}

/// ENG-065: while a kind's referenced entries alone exceed its budget its over-budget flag is set; the warning
/// naming it comes once per crossing and at most once a minute.
#[test]
fn eng_065_the_over_budget_flag_and_warning_come_once_per_crossing() {
    let (pool, assets, _) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"aaaaaa")
            .with("raw/b.txt", AssetKind::Raw, b"bbbbbb"),
        AssetConfig::default()
            .with_keep(Duration::from_secs(600))
            .with_budget(Budget::Data, 10),
    );
    let warnings = |assets: &AssetManager| assets.lock().warnings[Budget::Data.index()];
    let over = |assets: &AssetManager| assets.stats().over_budget(Budget::Data);
    let a = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let b = assets.request(request("raw/b.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert!(over(&assets));
    assert_eq!(warnings(&assets), 1);
    assert!(!assets.stats().over_budget(Budget::Sound));
    f3(&assets, secs(30.0));
    assert!(over(&assets));
    assert_eq!(warnings(&assets), 1, "once per crossing, however long it lasts");

    // Back within budget: b is evicted and the flag clears.
    drop(b);
    f3(&assets, secs(31.0));
    assert!(!over(&assets));
    assert_eq!(assets.stats().charge(Budget::Data).charge, 6);
    // A crossing within a minute of the last warning sets the flag without a warning.
    let b = assets.request(request("raw/b.txt", AssetKind::Raw), &text());
    settle_at(&pool, &assets, secs(32.0));
    assert!(over(&assets));
    assert_eq!(warnings(&assets), 1);
    drop(b);
    f3(&assets, secs(33.0));
    assert!(!over(&assets));
    // A minute after the last warning, a crossing warns again.
    let b = assets.request(request("raw/b.txt", AssetKind::Raw), &text());
    settle_at(&pool, &assets, secs(61.0));
    assert!(over(&assets));
    assert_eq!(warnings(&assets), 2);
    f3(&assets, secs(500.0));
    assert!(over(&assets));
    assert_eq!(warnings(&assets), 2);
    drop((a, b));
}

/// ENG-065: while a kind's charge is above 1.5 x its budget, its `normal` and `low` loads stay queued and its
/// `blocking` and `high` loads go ahead; other kinds load; the held loads start at the first F3 that finds the
/// charge at or below it.
#[test]
fn eng_065_normal_and_low_loads_wait_above_one_and_a_half_times_the_budget() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/big.txt", AssetKind::Raw, b"sixteen bytes..!")
            .with("raw/edge.txt", AssetKind::Raw, b"fifteen bytes..")
            .with("raw/normal.txt", AssetKind::Raw, b"n")
            .with("raw/low.txt", AssetKind::Raw, b"l")
            .with("raw/high.txt", AssetKind::Raw, b"h")
            .with("raw/blocking.txt", AssetKind::Raw, b"b")
            .with("sound/s.flac", AssetKind::Sound, b"s"),
        AssetConfig::default()
            .with_keep(Duration::ZERO)
            .with_budget(Budget::Data, 10),
    );
    let load = |asset: &str, kind, class| assets.request(Request::new(id(asset), kind, class), &text());
    // Exactly 1.5 x is not above it.
    let edge = load("raw/edge.txt", AssetKind::Raw, TaskClass::High);
    settle(&pool, &assets);
    let probe = load("raw/normal.txt", AssetKind::Raw, TaskClass::Normal);
    settle(&pool, &assets);
    assert_eq!(probe.state(), AssetState::Ready);
    drop((edge, probe));
    settle(&pool, &assets);
    assert_eq!(assets.stats().charge(Budget::Data), Charge::default());

    let big = load("raw/big.txt", AssetKind::Raw, TaskClass::High);
    settle(&pool, &assets);
    let reads = source.reads();
    let normal = load("raw/normal.txt", AssetKind::Raw, TaskClass::Normal);
    let low = load("raw/low.txt", AssetKind::Raw, TaskClass::Low);
    let high = load("raw/high.txt", AssetKind::Raw, TaskClass::High);
    let blocking = load("raw/blocking.txt", AssetKind::Raw, TaskClass::Blocking);
    let sound = load("sound/s.flac", AssetKind::Sound, TaskClass::Normal);
    settle(&pool, &assets);
    settle(&pool, &assets);
    assert_eq!(
        [&normal, &low, &high, &blocking, &sound].map(Handle::state),
        [
            AssetState::Queued,
            AssetState::Queued,
            AssetState::Ready,
            AssetState::Ready,
            AssetState::Ready
        ]
    );
    assert_eq!(source.reads(), reads + 3, "the held loads were not read");
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Queued), 2);

    // The big entry goes; its F3 starts the held loads.
    drop(big);
    settle(&pool, &assets);
    settle(&pool, &assets);
    assert_eq!(normal.state(), AssetState::Ready);
    assert_eq!(low.state(), AssetState::Ready);
    assert_eq!(source.reads(), reads + 5);
}

/// ENG-065: the manager holds at most `assets.max_entries` entries; a request for a new entry beyond that fails with
/// `limit` without an entry, while requests for held entries share them; refusals are logged at most once a
/// minute; once an entry is released, a new one loads.
#[test]
fn eng_065_a_new_entry_beyond_max_entries_fails_with_limit() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"a")
            .with("raw/b.txt", AssetKind::Raw, b"b")
            .with("raw/c.txt", AssetKind::Raw, b"c")
            .with("raw/d.txt", AssetKind::Raw, b"d"),
        AssetConfig::default().with_max_entries(2),
    );
    let load = |asset: &str| assets.request(request(asset, AssetKind::Raw), &text());
    let a = load("raw/a.txt");
    let b = load("raw/b.txt");
    let c = load("raw/c.txt");
    assert_eq!(c.state(), AssetState::Failed);
    let failure = c.failure().unwrap();
    assert_eq!(failure.reason, Reason::Limit);
    assert!(failure.detail.contains("limit of 2 entries"), "{failure}");
    assert!(!assets.contains(&id("raw/c.txt"), AssetKind::Raw), "no entry");
    let shared = load("raw/a.txt");
    assert_eq!(shared.state(), AssetState::Queued, "a held entry is shared");
    let d = load("raw/d.txt");
    assert_eq!(d.failure().unwrap().reason, Reason::Limit);
    settle(&pool, &assets);
    let stats = assets.stats();
    assert_eq!(stats.failures(Reason::Limit), 2);
    assert_eq!(stats.failed_ids(), [id("raw/c.txt"), id("raw/d.txt")]);
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Ready), 2);
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Failed), 0);
    assert_eq!(source.reads(), 2);
    assert_eq!(assets.lock().limit_lines, 1, "one line within the minute");
    drop((c, d));
    f3(&assets, secs(60.0));
    assert_eq!(load("raw/c.txt").failure().unwrap().reason, Reason::Limit);
    assert_eq!(assets.lock().limit_lines, 2, "a minute later, another line");

    // Released after its keep time, b makes room.
    drop(b);
    f3(&assets, secs(61.0));
    f3(&assets, secs(71.0));
    let c = load("raw/c.txt");
    settle(&pool, &assets);
    assert_eq!(c.get().as_deref().map(String::as_str), Some("c"));
    drop((a, shared));
}

/// Runs the queued stages one at a time, each followed by F3, and lists the entries in the order their reads
/// started.
fn start_order(pool: &TaskPool, assets: &AssetManager) -> Vec<AssetId> {
    let mut started = Vec::new();
    while pool.step() {
        drain(pool, assets);
        f3(assets, Duration::ZERO);
        started.extend(
            assets
                .changed()
                .into_iter()
                .filter(|change| change.state == AssetState::Loading)
                .map(|change| change.id),
        );
    }
    started
}

fn raw(assets: &AssetManager, asset: &str, class: TaskClass, key: u64) -> Handle<String> {
    assets.request(Request::new(id(asset), AssetKind::Raw, class).key(key), &text())
}

/// Q-1648, ENG-044: a `low` entry still queued, asked for again as `high`, takes the new request's class and sort
/// key: it starts before the queued `normal` entries, and before a queued `high` entry with a larger key. Its load
/// moves between the pool's queues; it is not queued twice, and it is read once.
#[test]
fn q_1648_a_queued_low_entry_asked_for_as_high_starts_before_queued_normal_entries() {
    let (pool, assets, source) = manager(
        Synthetic::default()
            .with("raw/first.txt", AssetKind::Raw, b"1")
            .with("raw/second.txt", AssetKind::Raw, b"2")
            .with("raw/high.txt", AssetKind::Raw, b"h")
            .with("raw/late.txt", AssetKind::Raw, b"l"),
    );
    let first = raw(&assets, "raw/first.txt", TaskClass::Normal, 0);
    let second = raw(&assets, "raw/second.txt", TaskClass::Normal, 1);
    let high = raw(&assets, "raw/high.txt", TaskClass::High, 5);
    let late = raw(&assets, "raw/late.txt", TaskClass::Low, 0);
    assert_eq!(pool.stats().queued, [0, 1, 2, 1]);
    let again = raw(&assets, "raw/late.txt", TaskClass::High, 1);
    assert_eq!(pool.stats().queued, [0, 2, 2, 0], "moved, not queued twice");
    assert_eq!(
        start_order(&pool, &assets),
        ["raw/late.txt", "raw/high.txt", "raw/first.txt", "raw/second.txt"].map(id)
    );
    assert_eq!(source.reads(), 4);
    for handle in [&first, &second, &high, &late, &again] {
        assert_eq!(handle.state(), AssetState::Ready);
    }
}

/// Q-1648: an entry whose read has started keeps its class when asked for again, both before the F3 that marks it
/// `loading` and after it: its next stage stays `low`, and a `normal` read queued after it goes first.
#[test]
fn q_1648_a_loading_entry_keeps_its_class_when_asked_for_again() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/late.txt", AssetKind::Raw, b"l")
            .with("raw/normal.txt", AssetKind::Raw, b"n"),
    );
    let late = raw(&assets, "raw/late.txt", TaskClass::Low, 0);
    assert!(pool.step(), "the read starts; the prepare stage is queued");
    let before_f3 = raw(&assets, "raw/late.txt", TaskClass::High, 0);
    f3(&assets, Duration::ZERO);
    assert_eq!(late.state(), AssetState::Loading);
    let after_f3 = raw(&assets, "raw/late.txt", TaskClass::Blocking, 0);
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    assert_eq!(pool.stats().queued, [0, 0, 1, 1]);
    assert!(pool.step());
    drain(&pool, &assets);
    f3(&assets, Duration::ZERO);
    assert_eq!(
        (late.state(), normal.state()),
        (AssetState::Loading, AssetState::Loading),
        "the normal read went first"
    );
    settle(&pool, &assets);
    for handle in [&late, &before_f3, &after_f3, &normal] {
        assert_eq!(handle.state(), AssetState::Ready);
    }
}

/// Q-1648: a repeat request no more urgent than a queued entry's load (a lower class, or the same class and a larger
/// sort key) leaves its class and key as they were.
#[test]
fn q_1648_a_less_urgent_repeat_request_does_not_lower_a_queued_entry() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/urgent.txt", AssetKind::Raw, b"u")
            .with("raw/first.txt", AssetKind::Raw, b"1")
            .with("raw/normal.txt", AssetKind::Raw, b"n"),
    );
    let urgent = raw(&assets, "raw/urgent.txt", TaskClass::High, 0);
    let first = raw(&assets, "raw/first.txt", TaskClass::High, 1);
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    let lower = raw(&assets, "raw/urgent.txt", TaskClass::Low, 0);
    let later_key = raw(&assets, "raw/urgent.txt", TaskClass::High, 9);
    assert_eq!(pool.stats().queued, [0, 2, 1, 0]);
    assert_eq!(
        start_order(&pool, &assets),
        ["raw/urgent.txt", "raw/first.txt", "raw/normal.txt"].map(id)
    );
    for handle in [&urgent, &first, &normal, &lower, &later_key] {
        assert_eq!(handle.state(), AssetState::Ready);
    }
}

/// Q-1652 item 3, ENG-065: a `normal` load held above 1.5 × its budget goes ahead when a later `high` request raises
/// it, while the budget still holds; a held `low` load raised to `normal` stays held until the budget allows it.
#[test]
fn q_1652_a_held_normal_load_is_released_by_a_later_high_request() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/big.txt", AssetKind::Raw, b"sixteen bytes..!")
            .with("raw/normal.txt", AssetKind::Raw, b"n")
            .with("raw/low.txt", AssetKind::Raw, b"l"),
        AssetConfig::default()
            .with_keep(Duration::ZERO)
            .with_budget(Budget::Data, 10),
    );
    let big = raw(&assets, "raw/big.txt", TaskClass::High, 0);
    settle(&pool, &assets);
    let reads = source.reads();
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    let low = raw(&assets, "raw/low.txt", TaskClass::Low, 0);
    settle(&pool, &assets);
    assert_eq!(
        (normal.state(), low.state()),
        (AssetState::Queued, AssetState::Queued)
    );
    assert_eq!(source.reads(), reads, "both loads are held");

    let raised = raw(&assets, "raw/normal.txt", TaskClass::High, 0);
    let still_held = raw(&assets, "raw/low.txt", TaskClass::Normal, 0);
    settle(&pool, &assets);
    settle(&pool, &assets);
    assert_eq!(
        (normal.state(), low.state()),
        (AssetState::Ready, AssetState::Queued)
    );
    assert_eq!(source.reads(), reads + 1);
    assert!(
        assets.stats().charge(Budget::Data).charge * 2 > 10 * 3,
        "the budget still holds"
    );

    drop(big);
    settle(&pool, &assets);
    settle(&pool, &assets);
    assert_eq!(low.state(), AssetState::Ready);
    assert_eq!(source.reads(), reads + 2);
    drop((raised, still_held));
}

/// ENG-062, Q-1648: an entry dropped while its load is still queued, and taken back within its keep time by a more
/// urgent request, is raised as a referenced entry would be.
#[test]
fn eng_062_a_queued_entry_taken_back_within_its_keep_time_is_raised() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/late.txt", AssetKind::Raw, b"l")
            .with("raw/normal.txt", AssetKind::Raw, b"n"),
    );
    let late = raw(&assets, "raw/late.txt", TaskClass::Low, 0);
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    drop(late);
    f3(&assets, Duration::ZERO);
    assert!(assets.is_unreferenced(&id("raw/late.txt"), AssetKind::Raw));
    let back = raw(&assets, "raw/late.txt", TaskClass::High, 0);
    assert!(!assets.is_unreferenced(&id("raw/late.txt"), AssetKind::Raw));
    assert_eq!(
        start_order(&pool, &assets),
        ["raw/late.txt", "raw/normal.txt"].map(id)
    );
    assert_eq!(
        (back.state(), normal.state()),
        (AssetState::Ready, AssetState::Ready)
    );
}

/// What a handle's waiters were told, in order: the text, or the failure's reason.
type Told = Arc<Mutex<Vec<Result<String, Reason>>>>;

fn told(handle: &Handle<String>) -> Told {
    let told = Told::default();
    let record = Arc::clone(&told);
    handle.on_finish(move |result| {
        record.lock().unwrap().push(
            result
                .map(|text| (*text).clone())
                .map_err(|failure| failure.reason),
        );
    });
    told
}

fn told_now(told: &Told) -> Vec<Result<String, Reason>> {
    told.lock().unwrap().clone()
}

/// A manager over `normal.txt` and `big.txt` whose data budget, once `big.txt` is ready, holds `normal` loads
/// (ENG-065); returns the pool, the manager and the ready `big.txt`.
fn holding_manager() -> (TaskPool, AssetManager, Handle<String>) {
    let (pool, assets, _) = manager_with(
        Synthetic::default()
            .with("raw/big.txt", AssetKind::Raw, b"sixteen bytes..!")
            .with("raw/normal.txt", AssetKind::Raw, b"n"),
        AssetConfig::default()
            .with_keep(Duration::ZERO)
            .with_budget(Budget::Data, 10),
    );
    let big = raw(&assets, "raw/big.txt", TaskClass::High, 0);
    settle(&pool, &assets);
    assert_eq!(big.state(), AssetState::Ready);
    (pool, assets, big)
}

/// ENG-051, ENG-065: a held load whose submission is refused at the F3 that would submit it fails at that F3, and
/// that F3 tells its waiters, once.
#[test]
fn eng_051_a_held_load_refused_at_f3_tells_its_waiters_once() {
    let (pool, assets, big) = holding_manager();
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    let normal_told = told(&normal);
    settle(&pool, &assets);
    assert_eq!(normal.state(), AssetState::Queued, "held");
    assert!(told_now(&normal_told).is_empty());

    // The pool quits, so the submission the next F3 makes is refused.
    drop(pool);
    drop(big);
    f3(&assets, Duration::ZERO);
    assert_eq!(normal.state(), AssetState::Failed);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)]);
    assert!(assets.changed().contains(&Change {
        id: id("raw/normal.txt"),
        kind: AssetKind::Raw,
        state: AssetState::Failed,
    }));
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)], "told once");
}

/// ENG-051, Q-1652: a held load raised to `high` by a later request whose submission is refused fails at that
/// request; the waiters of the earlier handle are told at the next F3, not inside the request, and once.
#[test]
fn eng_051_a_held_load_refused_when_raised_tells_its_waiters_once() {
    let (pool, assets, big) = holding_manager();
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    let normal_told = told(&normal);
    settle(&pool, &assets);
    assert_eq!(normal.state(), AssetState::Queued, "held");

    drop(pool);
    let raised = raw(&assets, "raw/normal.txt", TaskClass::High, 0);
    assert_eq!(raised.state(), AssetState::Failed);
    assert_eq!(
        raised.failure().map(|failure| failure.reason),
        Some(Reason::Internal)
    );
    assert!(told_now(&normal_told).is_empty(), "not told inside the request");
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)]);
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)], "told once");
    drop((big, raised));
}

/// ENG-051, ENG-047, Q-1653: a new entry whose submission is refused fails at its request; a waiter registered on its
/// handle after the request is told at the next F3, like any other failure, and once. A waiter registered after
/// that F3 is told at once.
#[test]
fn eng_051_a_new_entry_refused_at_its_request_tells_its_waiter_once() {
    let (pool, assets, _) = manager(Synthetic::default().with("raw/a.txt", AssetKind::Raw, b"a"));
    drop(pool);
    let a = raw(&assets, "raw/a.txt", TaskClass::Normal, 0);
    assert_eq!(a.state(), AssetState::Failed);
    let a_told = told(&a);
    assert!(told_now(&a_told).is_empty(), "not told before the next F3");
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&a_told), [Err(Reason::Internal)]);
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&a_told), [Err(Reason::Internal)], "told once");
    let late = told(&a);
    assert_eq!(
        told_now(&late),
        [Err(Reason::Internal)],
        "told at once after that F3"
    );
}

/// ENG-051, ENG-065, Q-1653: a request refused with `limit` fails at the request, and is listed and told at the next
/// F3, never inside the request call: the waiter registered after the request hears nothing until that F3, which
/// lists the failure and tells it once. The refusal has no entry, so it is not counted among the failed entries.
#[test]
fn eng_051_a_request_refused_with_limit_is_listed_and_told_at_the_next_f3() {
    let (pool, assets, _) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"a")
            .with("raw/b.txt", AssetKind::Raw, b"b"),
        AssetConfig::default().with_max_entries(1),
    );
    let a = raw(&assets, "raw/a.txt", TaskClass::Normal, 0);
    settle(&pool, &assets);
    assert_eq!(a.state(), AssetState::Ready);

    let b = raw(&assets, "raw/b.txt", TaskClass::Normal, 0);
    assert_eq!(b.failure().map(|failure| failure.reason), Some(Reason::Limit));
    let b_told = told(&b);
    assert!(told_now(&b_told).is_empty(), "not told inside the request");
    let refused = Change {
        id: id("raw/b.txt"),
        kind: AssetKind::Raw,
        state: AssetState::Failed,
    };
    assert!(
        !assets.changed().contains(&refused),
        "not listed before the next F3"
    );
    f3(&assets, Duration::ZERO);
    assert!(assets.changed().contains(&refused), "listed at the next F3");
    assert_eq!(told_now(&b_told), [Err(Reason::Limit)]);
    f3(&assets, Duration::ZERO);
    assert!(!assets.changed().contains(&refused), "listed once");
    assert_eq!(told_now(&b_told), [Err(Reason::Limit)], "told once");
    let stats = assets.stats();
    assert_eq!(stats.failures(Reason::Limit), 1);
    assert_eq!(stats.entries(AssetKind::Raw, AssetState::Failed), 0, "no entry");
    drop((a, b));
}

/// ENG-051, Q-1652, Q-1653: a held load raised by a later request and refused there fails at that request; neither
/// the earlier handle's waiter nor a waiter on the raising handle, registered after the request, is told inside the
/// call. The next F3 tells both, once each.
#[test]
fn eng_051_a_held_load_refused_when_raised_tells_every_handles_waiters_at_the_next_f3() {
    let (pool, assets, big) = holding_manager();
    let normal = raw(&assets, "raw/normal.txt", TaskClass::Normal, 0);
    let normal_told = told(&normal);
    settle(&pool, &assets);
    assert_eq!(normal.state(), AssetState::Queued, "held");

    drop(pool);
    let raised = raw(&assets, "raw/normal.txt", TaskClass::High, 0);
    assert_eq!(raised.state(), AssetState::Failed);
    let raised_told = told(&raised);
    assert!(told_now(&normal_told).is_empty(), "not told inside the request");
    assert!(told_now(&raised_told).is_empty(), "not told before the next F3");
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)]);
    assert_eq!(told_now(&raised_told), [Err(Reason::Internal)]);
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&normal_told), [Err(Reason::Internal)], "told once");
    assert_eq!(told_now(&raised_told), [Err(Reason::Internal)], "told once");
    drop((big, raised));
}

/// ENG-051, Q-1653: once an F3 has told an entry, a waiter registered later runs at once, however the entry
/// finished and through whichever handle: a new handle shared to a ready entry, and both handles of an external
/// entry its holder reported. Two entries told at one F3, each waiter registering one on the other, are both heard
/// at that F3, whichever is told first.
#[test]
fn eng_051_a_waiter_on_an_entry_an_f3_has_told_runs_at_once() {
    let source =
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"a")
            .with("raw/b.txt", AssetKind::Raw, b"b");
    let (pool, assets, _) = manager(source);
    let a = raw(&assets, "raw/a.txt", TaskClass::Normal, 0);
    let b = raw(&assets, "raw/b.txt", TaskClass::Normal, 0);
    let chained = Told::default();
    for (first, second) in [(&a, &b), (&b, &a)] {
        let (second, chained) = (second.clone(), Arc::clone(&chained));
        first.on_finish(move |_| {
            second.on_finish(move |result| {
                chained.lock().unwrap().push(
                    result
                        .map(|text| (*text).clone())
                        .map_err(|failure| failure.reason),
                );
            });
        });
    }
    settle(&pool, &assets);
    let heard = told_now(&chained);
    assert!(
        heard.len() == 2
            && ["a", "b"]
                .iter()
                .all(|text| heard.contains(&Ok((*text).to_owned()))),
        "both at the F3 that told them: {heard:?}"
    );

    let shared = raw(&assets, "raw/a.txt", TaskClass::High, 0);
    assert_eq!(
        told_now(&told(&shared)),
        [Ok("a".to_owned())],
        "a shared handle at once"
    );

    let texture = request("textures/a.ktx2", AssetKind::Texture);
    let keeper = || Box::new(Kept(Arc::default()));
    let (external, new) = assets.request_external(texture.clone(), keeper());
    assert!(new);
    assets.finish_external(&id("textures/a.ktx2"), AssetKind::Texture, Ok(4));
    f3(&assets, Duration::ZERO);
    let (again, new) = assets.request_external(texture, keeper());
    assert!(!new);
    for handle in [&external, &again] {
        let heard = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&heard);
        handle.on_finish(move |result| {
            assert!(result.is_ok());
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(
            heard.load(Ordering::SeqCst),
            1,
            "an external entry's handle at once"
        );
    }
    drop((a, b, shared, external, again));
}

/// Sets its flag when dropped: an external entry's keeper.
struct Kept(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Kept {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// ENG-050, ENG-060, ENG-062, ENG-066: an external entry (a texture its cache loads) is shared like any other, stays
/// `queued` until its holder reports it, and is charged at the next F3 what was reported; a later report (a version
/// at another quality) replaces the charge, and a failure reported for a ready entry changes nothing. Its keeper, the
/// first one given, stays until the entry is released at the end of its keep time.
#[test]
fn eng_060_an_external_entry_is_charged_what_its_holder_reports_and_keeps_its_keeper_until_released() {
    let (_pool, assets, _source) = manager(Synthetic::default());
    let first = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let second = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let texture = request("textures/a.ktx2", AssetKind::Texture);
    let (handle, new) = assets.request_external(texture.clone(), Box::new(Kept(Arc::clone(&first))));
    assert!(new);
    let (again, new) = assets.request_external(texture, Box::new(Kept(Arc::clone(&second))));
    assert!(!new);
    assert!(second.load(Ordering::SeqCst), "only the first keeper stays");

    assets.finish_external(&id("textures/a.ktx2"), AssetKind::Texture, Ok(100));
    assert_eq!(handle.state(), AssetState::Queued, "applied at F3 only");
    f3(&assets, Duration::ZERO);
    assert_eq!(again.state(), AssetState::Ready);
    let charge = |assets: &AssetManager| assets.stats().charge(Budget::Texture);
    assert_eq!(
        charge(&assets),
        Charge {
            charge: 100,
            referenced: 100
        }
    );

    assets.finish_external(&id("textures/a.ktx2"), AssetKind::Texture, Ok(40));
    f3(&assets, Duration::ZERO);
    assert_eq!(
        charge(&assets),
        Charge {
            charge: 40,
            referenced: 40
        }
    );
    assets.finish_external(
        &id("textures/a.ktx2"),
        AssetKind::Texture,
        Err(Failure::new(Reason::Invalid, "a new version failed")),
    );
    f3(&assets, Duration::ZERO);
    assert_eq!(handle.state(), AssetState::Ready);
    assert_eq!(assets.stats().failures(Reason::Invalid), 0);
    assert_eq!(assets.stats().entries(AssetKind::Texture, AssetState::Ready), 1);

    drop((handle, again));
    f3(&assets, secs(1.0));
    assert_eq!(
        charge(&assets),
        Charge {
            charge: 40,
            referenced: 0
        }
    );
    assert!(
        !first.load(Ordering::SeqCst),
        "the keeper went before the keep time ended"
    );
    f3(&assets, secs(1.0) + AssetConfig::DEFAULT_KEEP);
    assert!(!assets.contains(&id("textures/a.ktx2"), AssetKind::Texture));
    assert!(first.load(Ordering::SeqCst), "the keeper outlived its entry");
    assert_eq!(charge(&assets), Charge::default());
}

/// ENG-075 step 3, ENG-076: releasing the unreferenced entries releases each entry no handle holds at once, within its
/// keep time and without an F3 noting its drop first, and drops its keeper; it counts no eviction. An entry still held
/// stays, as does one whose last handle was dropped but which a new request took back first: what the new zone set
/// requests before the old one lets go is not released.
#[test]
fn eng_075_076_releasing_unreferenced_entries_ignores_keep_times_and_keeps_what_is_held() {
    let (_pool, assets, _source) = manager(Synthetic::default());
    let assets_ids = [
        "textures/held.ktx2",
        "textures/dropped.ktx2",
        "textures/shared.ktx2",
    ];
    let kept: Vec<_> = assets_ids
        .iter()
        .map(|_| Arc::new(std::sync::atomic::AtomicBool::new(false)))
        .collect();
    let mut handles: Vec<_> = assets_ids
        .iter()
        .zip(&kept)
        .map(|(asset, flag)| {
            let request = request(asset, AssetKind::Texture);
            assets
                .request_external(request, Box::new(Kept(Arc::clone(flag))))
                .0
        })
        .collect();
    for asset in assets_ids {
        assets.finish_external(&id(asset), AssetKind::Texture, Ok(100));
    }
    f3(&assets, Duration::ZERO);
    let shared = handles.pop().unwrap();
    let dropped = handles.pop().unwrap();
    drop((dropped, shared));
    let taken_back = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (shared, new) = assets.request_external(
        request(assets_ids[2], AssetKind::Texture),
        Box::new(Kept(Arc::clone(&taken_back))),
    );
    assert!(!new, "taken back, not loaded again");

    assert_eq!(assets.release_unreferenced(), 1);
    assert!(!assets.contains(&id(assets_ids[1]), AssetKind::Texture));
    assert!(
        kept[1].load(Ordering::SeqCst),
        "the released entry's keeper is dropped"
    );
    for index in [0, 2] {
        assert!(assets.contains(&id(assets_ids[index]), AssetKind::Texture));
        assert!(!kept[index].load(Ordering::SeqCst), "{}", assets_ids[index]);
    }
    assert_eq!(shared.state(), AssetState::Ready);
    let stats = assets.stats();
    assert_eq!(stats.evictions(), 0);
    assert_eq!(
        stats.charge(Budget::Texture),
        Charge {
            charge: 200,
            referenced: 200
        }
    );
    assert_eq!(assets.release_unreferenced(), 0);
    drop(handles);
}

/// ENG-067: an external entry records its request's class, and a later, more urgent request raises it; a less urgent
/// one leaves it.
#[test]
fn eng_067_an_external_entry_records_the_most_urgent_class_asked_for() {
    let (_pool, assets, _source) = manager(Synthetic::default());
    let texture = id("textures/a.ktx2");
    let class_request = |class| Request::new(texture.clone(), AssetKind::Texture, class);
    let (first, _) = assets.request_external(class_request(TaskClass::Normal), Box::new(()));
    assert_eq!(
        assets.entry_class(&texture, AssetKind::Texture),
        Some(TaskClass::Normal)
    );
    let (second, _) = assets.request_external(class_request(TaskClass::Blocking), Box::new(()));
    let (third, _) = assets.request_external(class_request(TaskClass::High), Box::new(()));
    assert_eq!(
        assets.entry_class(&texture, AssetKind::Texture),
        Some(TaskClass::Blocking)
    );
    drop((first, second, third));
}

/// PKG-073, ENG-055, Q-1657: the manager's largest asset bounds every kind's reads, with reason `limit`: a sound over
/// the configured size fails at its request without a read, and raising the setting loads it.
#[test]
fn q_1657_a_sound_over_the_configured_largest_asset_fails_with_limit() {
    let release = || Synthetic::default().with("sound/a.flac", AssetKind::Sound, &[0; 100]);
    let (pool, assets, source) = manager_with(release(), AssetConfig::default().with_max_asset_bytes(99));
    assert_eq!(assets.config().max_asset_bytes(), 99);
    let sound = assets.request(request("sound/a.flac", AssetKind::Sound), &text());
    settle(&pool, &assets);
    assert_eq!(sound.failure().map(|failure| failure.reason), Some(Reason::Limit));
    assert_eq!(source.reads(), 0, "refused before it was read");
    assert_eq!(assets.stats().failures(Reason::Limit), 1);

    let (pool, assets, source) = manager_with(release(), AssetConfig::default().with_max_asset_bytes(100));
    let sound = assets.request(request("sound/a.flac", AssetKind::Sound), &text());
    settle(&pool, &assets);
    assert_eq!(sound.state(), AssetState::Ready);
    assert_eq!(source.reads(), 1);
    assert_eq!(
        AssetConfig::default().max_asset_bytes(),
        256 << 20,
        "PKG-073's default"
    );
}

/// T-ENG-08 (ENG-050 to ENG-054, ENG-062 to ENG-065): two requests share an entry and its one load; dropping both
/// keeps it for its keep time, a request within it reloads nothing, and after it the entry is released; a longer
/// keep asked by a holder wins; over budget, unreferenced entries go oldest first and referenced ones stay; above
/// 1.5 x the budget `normal` loads wait and `blocking` ones go ahead; the entry limit refuses with `limit`.
#[test]
fn t_eng_08_entries_are_shared_kept_released_evicted_held_and_limited() {
    let (pool, assets, source) = manager_with(
        Synthetic::default()
            .with("raw/a.txt", AssetKind::Raw, b"aaaa")
            .with("raw/b.txt", AssetKind::Raw, b"bbbb")
            .with("raw/c.txt", AssetKind::Raw, b"cccc")
            .with("raw/d.txt", AssetKind::Raw, b"dddd")
            .with("raw/big.txt", AssetKind::Raw, b"eight by")
            .with("raw/normal.txt", AssetKind::Raw, b"n")
            .with("raw/blocking.txt", AssetKind::Raw, b"b")
            .with("raw/over.txt", AssetKind::Raw, b"o"),
        AssetConfig::default()
            .with_keep(Duration::from_secs(10))
            .with_budget(Budget::Data, 10)
            .with_max_entries(5),
    );
    let load = |asset: &str, class| assets.request(Request::new(id(asset), AssetKind::Raw, class), &text());
    let present = |asset: &str| assets.contains(&id(asset), AssetKind::Raw);

    // Two requests, one entry, one load.
    let first = load("raw/a.txt", TaskClass::Normal);
    let second = load("raw/a.txt", TaskClass::Normal);
    settle_at(&pool, &assets, secs(1.0));
    assert_eq!(source.reads(), 1);
    assert!(Arc::ptr_eq(&first.get().unwrap(), &second.get().unwrap()));
    assert_eq!(assets.stats().entries(AssetKind::Raw, AssetState::Ready), 1);

    // Both dropped: kept for its keep time; taken back within it without a reload.
    drop((first, second));
    f3(&assets, secs(2.0));
    assert!(assets.is_unreferenced(&id("raw/a.txt"), AssetKind::Raw));
    f3(&assets, secs(11.9));
    let back = load("raw/a.txt", TaskClass::Normal);
    assert_eq!(back.state(), AssetState::Ready);
    settle_at(&pool, &assets, secs(12.0));
    assert_eq!(source.reads(), 1, "nothing reloaded within the keep time");
    // Dropped again: released when the keep time ends, and the next request loads it again.
    drop(back);
    f3(&assets, secs(13.0));
    f3(&assets, secs(22.9));
    assert!(present("raw/a.txt"));
    f3(&assets, secs(23.0));
    assert!(!present("raw/a.txt"), "released after its keep time");

    // A holder asking for 30 s outlasts `assets.keep_s`.
    let short = load("raw/b.txt", TaskClass::Normal);
    let long = assets.request(
        Request::new(id("raw/b.txt"), AssetKind::Raw, TaskClass::Normal).keep_for(Duration::from_secs(30)),
        &text(),
    );
    settle_at(&pool, &assets, secs(24.0));
    drop((short, long));
    f3(&assets, secs(25.0));
    f3(&assets, secs(54.9));
    assert!(present("raw/b.txt"), "the longer keep wins");
    f3(&assets, secs(55.0));
    assert!(!present("raw/b.txt"));
    let reads = source.reads();

    // Over the 10-byte budget: the longest unreferenced entry goes first, referenced ones stay.
    let a = load("raw/a.txt", TaskClass::Normal);
    let b = load("raw/b.txt", TaskClass::Normal);
    settle_at(&pool, &assets, secs(60.0));
    drop(a);
    f3(&assets, secs(61.0));
    drop(b);
    f3(&assets, secs(62.0));
    let c = load("raw/c.txt", TaskClass::Normal);
    settle_at(&pool, &assets, secs(63.0));
    assert!(
        !present("raw/a.txt") && present("raw/b.txt"),
        "a, unreferenced longest, went"
    );
    let d = load("raw/d.txt", TaskClass::Normal);
    settle_at(&pool, &assets, secs(64.0));
    assert!(!present("raw/b.txt") && present("raw/c.txt") && present("raw/d.txt"));
    assert_eq!(assets.stats().evictions(), 2);
    assert_eq!(source.reads(), reads + 4);

    // Above 1.5 x the budget (8 + 8 = 16 bytes): a `normal` load waits, a `blocking` one goes ahead.
    let big = load("raw/big.txt", TaskClass::High);
    settle_at(&pool, &assets, secs(65.0));
    assert_eq!(
        assets.stats().charge(Budget::Data),
        Charge {
            charge: 16,
            referenced: 16
        },
        "referenced entries stay over budget"
    );
    let normal = load("raw/normal.txt", TaskClass::Normal);
    let blocking = load("raw/blocking.txt", TaskClass::Blocking);
    settle_at(&pool, &assets, secs(66.0));
    settle_at(&pool, &assets, secs(66.0));
    assert_eq!(
        (normal.state(), blocking.state()),
        (AssetState::Queued, AssetState::Ready)
    );
    // Five entries now; a sixth is refused with `limit`, while a held entry is still shared.
    let over = load("raw/over.txt", TaskClass::Normal);
    assert_eq!(over.failure().map(|failure| failure.reason), Some(Reason::Limit));
    assert!(!present("raw/over.txt"));
    assert_eq!(load("raw/c.txt", TaskClass::Normal).state(), AssetState::Ready);
    // The big entry goes, and the waiting `normal` load starts.
    drop(big);
    settle_at(&pool, &assets, secs(67.0));
    settle_at(&pool, &assets, secs(67.0));
    assert_eq!(normal.state(), AssetState::Ready);
    drop((c, d, normal, blocking, over));
}

/// T-ENG-09 (ENG-053, ENG-055 to ENG-057): through a mounted release, a missing ID, a wrong kind, a truncated blob, a
/// flipped byte, a file the reader refuses, a dependency cycle (two assets naming each other) and a panicking reader
/// each fail with their reason and leave their holders without a value (their kind's stand-in is the holder's:
/// ENG-056), and log exactly one line per asset ID however often they are requested; once unreferenced, the next
/// request tries again.
#[test]
fn t_eng_09_each_failure_has_its_reason_one_log_line_per_id_and_is_tried_again_once_unreferenced() {
    // The failure warning is a call site other tests reach (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_eng_09_each_failure_has_its_reason_one_log_line_per_id_and_is_tried_again_once_unreferenced"
    )) {
        return;
    }
    use cs_platform::log::{LogSettings, build_subscriber};

    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let mut builder = PackageBuilder::new(&store, "test.failures".parse().unwrap(), Version::new(1, 0, 0));
    // Two valid assets that name each other as dependencies (ENG-053).
    const CYCLE: [&str; 2] = ["raw/cycle-a.txt", "raw/cycle-b.txt"];
    let bodies: [(&str, Vec<u8>); 7] = [
        (CYCLE[0], b"names b".to_vec()),
        (CYCLE[1], b"names a".to_vec()),
        ("raw/kind.txt", b"fine".to_vec()),
        ("raw/truncated.txt", (0..=255).collect()),
        ("raw/flipped.txt", (0..=255).rev().collect()),
        ("raw/invalid.txt", b"bad".to_vec()),
        ("raw/panics.txt", b"panic".to_vec()),
    ];
    for (asset, bytes) in &bodies {
        builder
            .add_asset(PackageAsset {
                id: id(asset),
                kind: AssetKind::Raw,
                role: Role::Client,
                bytes,
                format: 1,
                already_compressed: false,
            })
            .unwrap();
    }
    let resolver = Arc::new(resolve_package(&store, builder));
    let blob = |asset: &str| store.blob_path(resolver.get(&id(asset)).unwrap().entry().hash);
    let stored = std::fs::read(blob("raw/truncated.txt")).unwrap();
    std::fs::write(blob("raw/truncated.txt"), &stored[..stored.len() / 2]).unwrap();
    let mut stored = std::fs::read(blob("raw/flipped.txt")).unwrap();
    let middle = stored.len() / 2;
    stored[middle] ^= 0x01;
    std::fs::write(blob("raw/flipped.txt"), &stored).unwrap();

    let pool = TaskPool::stepped(1);
    let assets = AssetManager::with_config(pool.sender(), AssetConfig::default());
    assets.set_source(Arc::new(ReleaseSource(Arc::clone(&resolver))));
    let cases = [
        ("raw/missing.txt", AssetKind::Raw, Reason::Missing),
        ("raw/kind.txt", AssetKind::Table, Reason::Kind),
        ("raw/truncated.txt", AssetKind::Raw, Reason::Size),
        ("raw/flipped.txt", AssetKind::Raw, Reason::Hash),
        ("raw/invalid.txt", AssetKind::Raw, Reason::Invalid),
        ("raw/panics.txt", AssetKind::Raw, Reason::Internal),
    ];

    let settings = LogSettings {
        console: false,
        ..LogSettings::default()
    };
    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    const ROUNDS: u64 = 3;
    tracing::subscriber::with_default(subscriber, || {
        for round in 0..ROUNDS {
            // Three holders of each asset at once.
            let handles: Vec<_> = cases
                .iter()
                .flat_map(|&(asset, kind, _)| {
                    (0..3).map(move |_| Request::new(id(asset), kind, TaskClass::Normal))
                })
                .map(|request| assets.request(request, &text()))
                .collect();
            // Three holders of the cycle's first asset, which names the second, which names the first back.
            let cycle: Vec<_> = (0..3)
                .map(|_| Request::new(id(CYCLE[0]), AssetKind::Raw, TaskClass::Normal))
                .chain([
                    Request::new(id(CYCLE[1]), AssetKind::Raw, TaskClass::Normal)
                        .dependency_of(id(CYCLE[0]), AssetKind::Raw),
                    Request::new(id(CYCLE[0]), AssetKind::Raw, TaskClass::Normal)
                        .dependency_of(id(CYCLE[1]), AssetKind::Raw),
                ])
                .map(|request| assets.request(request, &text()))
                .collect();
            settle_at(&pool, &assets, secs(round as f64));
            for holder in &cycle {
                assert_eq!(holder.state(), AssetState::Failed, "{}", holder.id());
                assert!(holder.get().is_none(), "{}: no value", holder.id());
                assert_eq!(
                    holder.failure().map(|failure| failure.reason),
                    Some(Reason::Dependency),
                    "{}: {:?}",
                    holder.id(),
                    holder.failure()
                );
            }
            for (handle, &(asset, kind, reason)) in handles.chunks(3).zip(&cases) {
                for holder in handle {
                    assert_eq!(holder.state(), AssetState::Failed, "{asset} as {kind}");
                    assert!(holder.get().is_none(), "{asset}: no value");
                    assert_eq!(
                        holder.failure().map(|failure| failure.reason),
                        Some(reason),
                        "{asset} as {kind}: {:?}",
                        holder.failure()
                    );
                }
            }
            // Unreferenced, each failed entry goes at the next F3 (it has no keep time), so the next round
            // tries again.
            drop((handles, cycle));
            f3(&assets, secs(round as f64 + 0.5));
            for &(asset, kind, _) in &cases {
                assert!(!assets.contains(&id(asset), kind), "{asset} released");
            }
            for asset in CYCLE {
                assert!(!assets.contains(&id(asset), AssetKind::Raw), "{asset} released");
            }
        }
    });
    // Each round tried each asset once more: one failure per asset and round, whatever the holders.
    let stats = assets.stats();
    for &(asset, _, reason) in &cases {
        assert_eq!(stats.failures(reason), ROUNDS, "{asset}");
    }
    assert_eq!(
        stats.failures(Reason::Dependency),
        2 * ROUNDS,
        "both assets of the cycle"
    );
    // One warning line per asset ID, naming it and its reason, in all three rounds.
    let lines: Vec<String> = guard
        .recent_lines()
        .into_iter()
        .filter(|line| line.contains("asset could not load"))
        .collect();
    assert_eq!(lines.len(), cases.len() + CYCLE.len(), "{lines:#?}");
    let cycle = CYCLE.map(|asset| (asset, AssetKind::Raw, Reason::Dependency));
    for &(asset, _, reason) in cases.iter().chain(&cycle) {
        let named: Vec<_> = lines
            .iter()
            .filter(|line| line.contains(&format!("asset={asset} ")))
            .collect();
        assert_eq!(named.len(), 1, "{asset}: {lines:#?}");
        assert!(named[0].contains(&format!("reason={reason}")), "{}", named[0]);
    }
}

/// A request for `asset` as a dependency of `parent` (ENG-053), both `raw`.
fn dependency(asset: &str, parent: &str) -> Request {
    request(asset, AssetKind::Raw).dependency_of(id(parent), AssetKind::Raw)
}

/// ENG-053, ENG-055: two assets naming each other close a dependency cycle. The request that closes it is refused
/// with `dependency` and makes no handle on the cycle; both entries, not finished yet, fail with `dependency` and
/// their loads never run. The asset that names the cycle from outside it is not on it: it loads, keeping a failed
/// dependency (ENG-056). Released once unreferenced, the cycle is forgotten, and the next requests try again.
#[test]
fn eng_053_a_two_entry_cycle_fails_both_entries_with_dependency() {
    let (pool, assets, source) = manager(
        Synthetic::default()
            .with("raw/root.txt", AssetKind::Raw, b"root")
            .with("raw/a.txt", AssetKind::Raw, b"alpha")
            .with("raw/b.txt", AssetKind::Raw, b"beta"),
    );
    for round in 0..2 {
        let root = assets.request(request("raw/root.txt", AssetKind::Raw), &text());
        let a = assets.request(dependency("raw/a.txt", "raw/root.txt"), &text());
        let b = assets.request(dependency("raw/b.txt", "raw/a.txt"), &text());
        assert_eq!((a.state(), b.state()), (AssetState::Queued, AssetState::Queued));
        let closing = assets.request(dependency("raw/a.txt", "raw/b.txt"), &text());
        assert_eq!(closing.state(), AssetState::Failed);
        assert_eq!(
            closing.failure().map(|failure| failure.reason),
            Some(Reason::Dependency)
        );
        for (handle, asset) in [(&a, "raw/a.txt"), (&b, "raw/b.txt")] {
            assert_eq!(handle.state(), AssetState::Failed, "{asset}");
            let failure = handle.failure().unwrap();
            assert_eq!(failure.reason, Reason::Dependency, "{asset}");
            assert!(failure.detail.contains("dependency cycle"), "{failure}");
        }
        settle(&pool, &assets);
        assert_eq!(root.get().as_deref().map(String::as_str), Some("root"));
        assert!(a.get().is_none() && b.get().is_none());
        assert_eq!(source.reads(), round + 1, "only the root is read");
        let stats = assets.stats();
        assert_eq!(stats.failures(Reason::Dependency), 2 * (round as u64 + 1));
        assert_eq!(stats.entries(AssetKind::Raw, AssetState::Failed), 2);

        // The refused request held nothing: dropping the cycle's handles releases both at the next F3.
        drop((a, b, closing));
        f3(&assets, Duration::ZERO);
        assert!(!assets.contains(&id("raw/a.txt"), AssetKind::Raw));
        assert!(!assets.contains(&id("raw/b.txt"), AssetKind::Raw));
        drop(root);
        assets.release_unreferenced();
        assert!(!assets.contains(&id("raw/root.txt"), AssetKind::Raw));
    }
    // Forgotten with their entries: the same assets named without the cycle load.
    let a = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let b = assets.request(dependency("raw/b.txt", "raw/a.txt"), &text());
    settle(&pool, &assets);
    assert_eq!(a.get().as_deref().map(String::as_str), Some("alpha"));
    assert_eq!(b.get().as_deref().map(String::as_str), Some("beta"));
}

/// ENG-053: an asset naming itself is a cycle of one: the request is refused with `dependency` without a handle on
/// the entry, and the entry, not finished yet, fails with `dependency`. Nothing holds it but its holders, so once
/// unreferenced it is released, and the next request tries again.
#[test]
fn eng_053_an_asset_naming_itself_fails_with_dependency_and_is_released_once_unreferenced() {
    let (pool, assets, source) = manager(Synthetic::default().with("raw/a.txt", AssetKind::Raw, b"alpha"));
    let a = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    let itself = assets.request(dependency("raw/a.txt", "raw/a.txt"), &text());
    for handle in [&a, &itself] {
        assert_eq!(handle.state(), AssetState::Failed);
        let failure = handle.failure().unwrap();
        assert_eq!(failure.reason, Reason::Dependency);
        assert!(failure.detail.contains("names itself"), "{failure}");
    }
    settle(&pool, &assets);
    assert_eq!(source.reads(), 0, "its load was cancelled");
    assert!(a.get().is_none());
    assert_eq!(assets.stats().failures(Reason::Dependency), 1);
    drop(a);
    f3(&assets, Duration::ZERO);
    assert!(
        !assets.contains(&id("raw/a.txt"), AssetKind::Raw),
        "released while the refused handle lives"
    );
    let again = assets.request(request("raw/a.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(again.get().as_deref().map(String::as_str), Some("alpha"));
    drop(itself);
}

/// ENG-053: a chain of dependencies 16 deep below its root loads; a request that would put an asset at depth 17 is
/// refused with `dependency` and has no entry, its parent keeping a failed dependency and loading (ENG-056); the next
/// F3 lists the refusal (ENG-051). A request that joins two chains counts both: the depth above the parent and the
/// chain below the requested asset; refused, it leaves the requested asset's entry as it was, and no F3 lists that
/// entry as failed.
#[test]
fn eng_053_a_chain_16_deep_is_accepted_and_one_deeper_is_refused() {
    let name = |chain: &str, depth: usize| format!("raw/{chain}{depth}.txt");
    let mut source = Synthetic::default();
    for depth in 0..=17 {
        source = source.with(&name("d", depth), AssetKind::Raw, b"link");
    }
    for depth in 0..=8 {
        source = source.with(&name("e", depth), AssetKind::Raw, b"link");
    }
    let (pool, assets, _) = manager(source);
    let mut chain = vec![assets.request(request(&name("d", 0), AssetKind::Raw), &text())];
    for depth in 1..=MAX_DEPENDENCY_DEPTH {
        chain.push(assets.request(dependency(&name("d", depth), &name("d", depth - 1)), &text()));
    }
    let deeper = assets.request(dependency(&name("d", 17), &name("d", 16)), &text());
    assert_eq!(deeper.state(), AssetState::Failed);
    let failure = deeper.failure().unwrap();
    assert_eq!(failure.reason, Reason::Dependency);
    assert!(failure.detail.contains("17 deep"), "{failure}");
    assert!(!assets.contains(&id(&name("d", 17)), AssetKind::Raw), "no entry");
    settle(&pool, &assets);
    for (depth, link) in chain.iter().enumerate() {
        assert_eq!(link.state(), AssetState::Ready, "depth {depth}");
    }
    let failed = |asset: &str| Change {
        id: id(asset),
        kind: AssetKind::Raw,
        state: AssetState::Failed,
    };
    assert!(assets.changed().contains(&failed(&name("d", 17))));
    assert_eq!(assets.stats().failures(Reason::Dependency), 1);

    // A chain of 8 below e0: named from depth 7 it ends at depth 16; from depth 8 it would end at 17.
    let mut other = vec![assets.request(request(&name("e", 0), AssetKind::Raw), &text())];
    for depth in 1..=8 {
        other.push(assets.request(dependency(&name("e", depth), &name("e", depth - 1)), &text()));
    }
    let refused = assets.request(dependency(&name("e", 0), &name("d", 8)), &text());
    assert_eq!(
        refused.failure().map(|failure| failure.reason),
        Some(Reason::Dependency)
    );
    let joined = assets.request(dependency(&name("e", 0), &name("d", 7)), &text());
    assert!(joined.failure().is_none());
    settle(&pool, &assets);
    assert_eq!(joined.state(), AssetState::Ready);
    assert!(
        !assets.changed().contains(&failed(&name("e", 0))),
        "{:?}",
        assets.changed()
    );
    assert_eq!(assets.stats().failures(Reason::Dependency), 2);
}

/// ENG-053, ENG-056: a dependency is requested with its parent entry's class, whatever the class its request
/// names; a dependency that fails (here `missing`) does not fail its parent, which loads and keeps the failed
/// dependency's handle; a parent with no entry leaves the request's own class.
#[test]
fn eng_053_a_dependency_has_its_parents_class_and_its_failure_does_not_fail_the_parent() {
    let (pool, assets, _) = manager(
        Synthetic::default()
            .with("raw/parent.txt", AssetKind::Raw, b"parent")
            .with("raw/child.txt", AssetKind::Raw, b"child")
            .with("raw/orphan.txt", AssetKind::Raw, b"orphan"),
    );
    let parent = assets.request(
        Request::new(id("raw/parent.txt"), AssetKind::Raw, TaskClass::High),
        &text(),
    );
    let child = assets.request(
        Request::new(id("raw/child.txt"), AssetKind::Raw, TaskClass::Low)
            .dependency_of(id("raw/parent.txt"), AssetKind::Raw),
        &text(),
    );
    let missing = assets.request(dependency("raw/missing.txt", "raw/parent.txt"), &text());
    let orphan = assets.request(
        Request::new(id("raw/orphan.txt"), AssetKind::Raw, TaskClass::Low)
            .dependency_of(id("raw/gone.txt"), AssetKind::Raw),
        &text(),
    );
    assert_eq!(
        assets.entry_class(&id("raw/child.txt"), AssetKind::Raw),
        Some(TaskClass::High)
    );
    assert_eq!(
        assets.entry_class(&id("raw/orphan.txt"), AssetKind::Raw),
        Some(TaskClass::Low)
    );
    settle(&pool, &assets);
    assert_eq!(
        missing.failure().map(|failure| failure.reason),
        Some(Reason::Missing)
    );
    assert_eq!(parent.state(), AssetState::Ready);
    assert_eq!(parent.get().as_deref().map(String::as_str), Some("parent"));
    assert_eq!(child.state(), AssetState::Ready);
    assert_eq!(orphan.state(), AssetState::Ready);
    assert_eq!(assets.stats().failures(Reason::Dependency), 0);
}

/// A folder package's files as the manager's source, which a test edits as a developer would (ENG-085): no manifest,
/// so kinds are not checked, and a missing file is `missing`.
#[derive(Default)]
pub(crate) struct Folder(Mutex<BTreeMap<AssetId, Vec<u8>>>);

impl Folder {
    pub(crate) fn write(&self, asset: &str, bytes: &[u8]) {
        self.0.lock().unwrap().insert(id(asset), bytes.to_vec());
    }

    pub(crate) fn delete(&self, asset: &str) {
        self.0.lock().unwrap().remove(&id(asset));
    }
}

impl AssetSource for Folder {
    fn resolve(&self, _id: &AssetId) -> Result<Resolved, Failure> {
        Ok(Resolved {
            kind: None,
            size: None,
        })
    }

    fn read_asset(&self, id: &AssetId, _max_bytes: u64) -> Result<Vec<u8>, Failure> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| Failure::new(Reason::Missing, format!("{id}: no such file")))
    }
}

fn folder_manager() -> (TaskPool, AssetManager, Arc<Folder>) {
    let pool = TaskPool::stepped(2);
    let assets = AssetManager::with_config(pool.sender(), AssetConfig::default());
    let folder = Arc::new(Folder::default());
    assets.set_source(Arc::clone(&folder) as Arc<dyn AssetSource>);
    (pool, assets, folder)
}

/// Runs every stage; each completion must be of `class`, then F3.
fn settle_as(pool: &TaskPool, assets: &AssetManager, class: TaskClass) {
    while pool.step() {}
    while let Some(completion) = pool.try_next() {
        assert_eq!(completion.class(), class, "{}", completion.description());
        assert!(assets.accept(completion).is_none());
    }
    f3(assets, Duration::ZERO);
}

/// ENG-085: a valid change of a loaded asset is read and prepared again by a `high` task and replaces the entry's
/// value at the F3 that applies it, in that frame: the holders keep their handles and get the new data from them, a
/// new request shares the entry and has it too, the charge follows the new size, and the entry is listed as changed.
#[test]
fn eng_085_a_valid_change_replaces_the_entry_with_its_handles_kept() {
    let (pool, assets, folder) = folder_manager();
    folder.write("textures/a.txt", b"old");
    let holder = assets.request(request("textures/a.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(holder.get().as_deref().map(String::as_str), Some("old"));

    folder.write("textures/a.txt", b"newer");
    let reload = assets.reload(&id("textures/a.txt"));
    assert_eq!(
        reload,
        Reload {
            queued: 1,
            external: Vec::new()
        }
    );
    // Nothing changes before the F3 that applies the reload.
    while pool.step() {}
    assert_eq!(holder.get().as_deref().map(String::as_str), Some("old"));
    while let Some(completion) = pool.try_next() {
        assert_eq!(
            completion.class(),
            TaskClass::High,
            "{}",
            completion.description()
        );
        assert!(assets.accept(completion).is_none());
    }
    f3(&assets, Duration::ZERO);
    assert_eq!(holder.state(), AssetState::Ready);
    assert_eq!(holder.get().as_deref().map(String::as_str), Some("newer"));
    assert_eq!(
        assets.changed(),
        [Change {
            id: id("textures/a.txt"),
            kind: AssetKind::Raw,
            state: AssetState::Ready,
        }]
    );
    assert_eq!(assets.stats().charge(Budget::Data).charge, 5);
    assert_eq!(assets.reloaded(), 1);
    let again = assets.request(request("textures/a.txt", AssetKind::Raw), &text());
    assert_eq!(again.get().as_deref().map(String::as_str), Some("newer"));
    assert_eq!(
        assets.stats().entries(AssetKind::Raw, AssetState::Ready),
        1,
        "one entry"
    );
}

/// ENG-085: an invalid change leaves the old data with its holders, and logs exactly one error line naming the file
/// and the validator's message.
#[test]
fn eng_085_an_invalid_change_keeps_the_old_data_and_logs_one_line() {
    // The error line is a call site other tests may reach (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::eng_085_an_invalid_change_keeps_the_old_data_and_logs_one_line"
    )) {
        return;
    }
    use cs_platform::log::{LogSettings, build_subscriber};

    let (pool, assets, folder) = folder_manager();
    folder.write("strings/a.txt", b"good");
    let whole = assets.request(request("strings/a.txt", AssetKind::Raw), &text());
    let streamed = assets.request(request("strings/a.txt", AssetKind::Raw).streamed(), &text());
    settle(&pool, &assets);
    let settings = LogSettings {
        console: false,
        ..LogSettings::default()
    };
    let (subscriber, guard) = build_subscriber(&settings).unwrap();
    tracing::subscriber::with_default(subscriber, || {
        folder.write("strings/a.txt", b"bad");
        assert_eq!(assets.reload(&id("strings/a.txt")).queued, 2);
        settle_as(&pool, &assets, TaskClass::High);
    });
    for holder in [&whole, &streamed] {
        assert_eq!(holder.state(), AssetState::Ready);
        assert_eq!(holder.get().as_deref().map(String::as_str), Some("good"));
    }
    assert!(assets.changed().is_empty(), "{:?}", assets.changed());
    assert_eq!(assets.reloaded(), 0);
    let lines: Vec<String> = guard
        .recent_lines()
        .into_iter()
        .filter(|line| line.contains("hot reload refused"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(lines[0].contains("ERROR"), "{}", lines[0]);
    assert!(lines[0].contains("strings/a.txt"), "{}", lines[0]);
    assert!(lines[0].contains("not a valid text"), "{}", lines[0]);
}

/// ENG-085: a deleted file's ID is removed: the entry loaded before stays with its holders, and a later request fails
/// with `missing`; once the file is added again, a request loads it.
#[test]
fn eng_085_a_deleted_file_fails_later_requests_with_missing_until_it_is_added() {
    let (pool, assets, folder) = folder_manager();
    folder.write("sounds/a.txt", b"there");
    let holder = assets.request(request("sounds/a.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);

    folder.delete("sounds/a.txt");
    assets.remove(&id("sounds/a.txt"));
    let later = assets.request(request("sounds/a.txt", AssetKind::Raw), &text());
    assert_eq!(
        later.failure().map(|failure| failure.reason),
        Some(Reason::Missing)
    );
    settle(&pool, &assets);
    assert_eq!(
        holder.get().as_deref().map(String::as_str),
        Some("there"),
        "kept until released"
    );
    assert_eq!(later.state(), AssetState::Failed);

    folder.write("sounds/a.txt", b"back");
    assets.reload(&id("sounds/a.txt"));
    settle(&pool, &assets);
    let added = assets.request(request("sounds/a.txt", AssetKind::Raw), &text());
    settle(&pool, &assets);
    assert_eq!(added.get().as_deref().map(String::as_str), Some("back"));
    assert_eq!(holder.get().as_deref().map(String::as_str), Some("back"));
}
