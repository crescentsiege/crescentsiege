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
    Reader::new(1 << 20, |_, bytes| {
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
/// an asset over the reader's limit fails `invalid` without a read.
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
    let assets = AssetManager::new(pool.sender());
    assets.set_source(Arc::new(ReleaseSource(Arc::clone(&resolver))));
    let bytes = Reader::new(64, |_, bytes: Vec<u8>| {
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
            Some(Reason::Invalid)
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
            Reason::Size,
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

/// ENG-051, ENG-047: a new entry whose submission is refused fails at its request; a waiter on its handle is told
/// at once, and not again at F3.
#[test]
fn eng_051_a_new_entry_refused_at_its_request_tells_its_waiter_once() {
    let (pool, assets, _) = manager(Synthetic::default().with("raw/a.txt", AssetKind::Raw, b"a"));
    drop(pool);
    let a = raw(&assets, "raw/a.txt", TaskClass::Normal, 0);
    assert_eq!(a.state(), AssetState::Failed);
    let a_told = told(&a);
    assert_eq!(told_now(&a_told), [Err(Reason::Internal)], "told at once");
    f3(&assets, Duration::ZERO);
    f3(&assets, Duration::ZERO);
    assert_eq!(told_now(&a_told), [Err(Reason::Internal)], "told once");
}
