use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cs_formats::texture::{
    ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    write,
};
use cs_render::{GpuDevice, LoadState, TextureCache, TextureCacheConfig, TextureHandle};

use super::*;
use crate::assets::manager::tests::Synthetic;
use crate::assets::manager::{AssetConfig, AssetState, Budget, Resolved};
use crate::tasks::{PoolConfig, TaskPool};

const WIDTH: u32 = 16;
const HEIGHT: u32 = 8;
/// The GPU bytes of one [`WIDTH`] × [`HEIGHT`] RGBA8 texture without mips.
const BYTES: u64 = (WIDTH * HEIGHT * 4) as u64;

/// A texture sequence of the fixture's release (TEX-020), whose frames are [`FRAMES`].
const SEQUENCE: &str = "textures/seq.cstexseq";
const SEQUENCE_TOML: &[u8] =
    b"frames = [\"textures/f0.ktx2\", \"textures/f1.ktx2\"]\nframe_rate = 2\nloop_mode = \"loop\"\n";
const FRAMES: [&str; 2] = ["textures/f0.ktx2", "textures/f1.ktx2"];
/// A texture sequence of the fixture's release that names itself as its first frame (ENG-053).
const SELF_SEQUENCE: &str = "textures/self.cstexseq";
const SELF_SEQUENCE_TOML: &[u8] =
    b"frames = [\"textures/self.cstexseq\", \"textures/f0.ktx2\"]\nframe_rate = 2\n\
                                    loop_mode = \"loop\"\n";

fn id(text: &str) -> AssetId {
    text.parse().unwrap()
}

/// A [`WIDTH`] × [`HEIGHT`] RGBA8 texture of one colour, without mips.
fn solid_ktx2(rgba: [u8; 4]) -> Vec<u8> {
    let pixels = rgba.repeat((WIDTH * HEIGHT) as usize);
    ktx2(&[&pixels])
}

/// A [`WIDTH`] × [`HEIGHT`] RGBA8 texture with `levels`.
fn ktx2(levels: &[&[u8]]) -> Vec<u8> {
    write(&WriteTexture {
        info: TextureInfo {
            width: WIDTH,
            height: HEIGHT,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: Supercompression::None,
        levels,
        global_data: &[],
    })
    .unwrap()
}

/// A [`WIDTH`] × [`HEIGHT`] RGBA8 texture with its half-size mip: [`BYTES`] and a quarter of that.
fn mips_ktx2() -> Vec<u8> {
    let top = [90_u8, 90, 200, 255].repeat((WIDTH * HEIGHT) as usize);
    let half = [90_u8, 90, 200, 255].repeat((WIDTH * HEIGHT / 4) as usize);
    ktx2(&[&top, &half])
}

/// A release whose reads of `textures/slow.ktx2` wait until `gate` opens; every read is recorded, with the name of
/// the thread that made it.
struct Gated {
    inner: Synthetic,
    gate: Arc<AtomicBool>,
    reads: Arc<Mutex<Vec<(String, String)>>>,
}

impl AssetSource for Gated {
    fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
        self.inner.resolve(id)
    }

    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> Result<Vec<u8>, Failure> {
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        self.reads.lock().unwrap().push((id.as_str().to_owned(), thread));
        if id.as_str() == "textures/slow.ktx2" {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !self.gate.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.inner.read_asset(id, max_bytes)
    }
}

struct Fixture {
    pool: TaskPool,
    /// Whether the pool has no threads, so that [`settle`] runs its stages.
    stepped: bool,
    manager: AssetManager,
    cache: TextureCache,
    classes: RequestClasses,
    gate: Arc<AtomicBool>,
    /// Every read of the release, with the name of the thread that made it.
    reads: Arc<Mutex<Vec<(String, String)>>>,
}

impl Fixture {
    /// How many times `id` was read.
    fn reads_of(&self, id: &str) -> usize {
        self.reads
            .lock()
            .unwrap()
            .iter()
            .filter(|(read, _)| read == id)
            .count()
    }
}

/// A pool of two `cs-worker-<n>` threads (ENG-042), as the client's.
fn threads() -> TaskPool {
    TaskPool::start(&PoolConfig::new(2, 1_024, 64).unwrap()).unwrap()
}

/// A texture cache whose textures are entries of a manager with `config`, over a release of three textures and a
/// sound; `textures/slow.ktx2` is read only once the fixture's gate opens. The manager's loads, the textures' included,
/// run on a pool of two worker threads, as in the client.
fn fixture(config: AssetConfig) -> Fixture {
    fixture_on(config, threads(), false)
}

/// [`fixture`] on `pool`, `stepped` when it has no threads and [`settle`] runs its stages.
fn fixture_on(config: AssetConfig, pool: TaskPool, stepped: bool) -> Fixture {
    let manager = AssetManager::with_config(pool.sender(), config);
    let reads = Arc::new(Mutex::new(Vec::new()));
    let gate = Arc::new(AtomicBool::new(true));
    let source: Arc<dyn AssetSource> = Arc::new(Gated {
        inner: Synthetic::default()
            .with(
                "textures/a.ktx2",
                AssetKind::Texture,
                &solid_ktx2([200, 30, 30, 255]),
            )
            .with(
                "textures/slow.ktx2",
                AssetKind::Texture,
                &solid_ktx2([30, 200, 30, 255]),
            )
            .with("textures/mips.ktx2", AssetKind::Texture, &mips_ktx2())
            .with(
                "textures/f0.ktx2",
                AssetKind::Texture,
                &solid_ktx2([10, 10, 10, 255]),
            )
            .with(
                "textures/f1.ktx2",
                AssetKind::Texture,
                &solid_ktx2([20, 20, 20, 255]),
            )
            .with(SEQUENCE, AssetKind::Texture, SEQUENCE_TOML)
            .with(SELF_SEQUENCE, AssetKind::Texture, SELF_SEQUENCE_TOML)
            .with("sounds/a.flac", AssetKind::Sound, b"not a texture"),
        gate: Arc::clone(&gate),
        reads: Arc::clone(&reads),
    });
    manager.set_source(Arc::clone(&source));
    let failures = ReadFailures::default();
    let mut cache = TextureCache::new(
        GpuDevice::headless().unwrap(),
        TextureCacheConfig {
            worker_threads: 1,
            ..TextureCacheConfig::default()
        },
        texture_reader(source, failures.clone(), manager.read_limit()),
    )
    .unwrap();
    let ledger = ManagedTextures::new(manager.clone(), TaskClass::Normal, failures);
    let classes = ledger.classes();
    cache.set_ledger(Box::new(ledger));
    Fixture {
        pool,
        stepped,
        manager,
        cache,
        classes,
        gate,
        reads,
    }
}

/// Uploads until `handle` is ready or failed, then runs F3 at `now`.
fn settle(fixture: &mut Fixture, handle: &TextureHandle, now: Duration) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while handle.state() == LoadState::Loading {
        assert!(Instant::now() < deadline, "{} never finished", handle.id());
        if fixture.stepped {
            while fixture.pool.step() {}
        }
        fixture.cache.upload_frame().unwrap();
        if handle.state() == LoadState::Loading {
            fixture.cache.wait_for_worker(Duration::from_millis(50)).ok();
        }
    }
    fixture.manager.apply(now, Duration::from_secs(60));
}

fn entries(manager: &AssetManager, state: AssetState) -> usize {
    manager.stats().entries(AssetKind::Texture, state)
}

/// ENG-050, ENG-060: a texture request is a `texture` entry of the asset manager, `queued` until the cache has
/// uploaded it and `ready` from the next F3, charged to the `texture` budget the GPU bytes it was allocated with,
/// all referenced while its handle lives; a second request shares the entry. A read the release refuses fails the
/// entry with its reason.
#[test]
fn eng_050_060_a_texture_request_is_a_texture_entry_charged_its_gpu_bytes() {
    let mut fixture = fixture(AssetConfig::default());
    let texture = fixture.cache.load(id("textures/a.ktx2"));
    assert!(
        fixture
            .manager
            .contains(&id("textures/a.ktx2"), AssetKind::Texture)
    );
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 1);

    settle(&mut fixture, &texture, Duration::ZERO);
    assert_eq!(texture.state(), LoadState::Ready);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
    let stats = fixture.manager.stats();
    assert_eq!(
        stats.charge(Budget::Texture),
        crate::assets::manager::Charge {
            charge: BYTES,
            referenced: BYTES
        }
    );
    for budget in Budget::ALL
        .into_iter()
        .filter(|budget| *budget != Budget::Texture)
    {
        assert_eq!(stats.charge(budget).charge, 0, "{}", budget.name());
    }

    let again = fixture.cache.load(id("textures/a.ktx2"));
    assert!(again.shares_resource(&texture));
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
    assert_eq!(fixture.manager.stats().charge(Budget::Texture).charge, BYTES);

    let missing = fixture.cache.load(id("textures/missing.ktx2"));
    settle(&mut fixture, &missing, Duration::ZERO);
    let wrong = fixture.cache.load(id("sounds/a.flac"));
    settle(&mut fixture, &wrong, Duration::ZERO);
    let stats = fixture.manager.stats();
    assert_eq!(stats.entries(AssetKind::Texture, AssetState::Failed), 2);
    assert_eq!(stats.failures(Reason::Missing), 1);
    assert_eq!(stats.failures(Reason::Kind), 1);
    assert_eq!(
        fixture.cache.failed_ids(),
        [id("sounds/a.flac"), id("textures/missing.ktx2")]
    );
}

/// ENG-064: a texture whose handle lives is never evicted, even with its budget below it: it stays resident and
/// charged, and the budget is flagged over (ENG-065).
#[test]
fn eng_064_a_texture_in_use_is_not_evicted() {
    let mut fixture = fixture(AssetConfig::default().with_budget(Budget::Texture, BYTES / 2));
    let texture = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &texture, Duration::ZERO);
    for second in [1, 60, 600] {
        fixture
            .manager
            .apply(Duration::from_secs(second), Duration::from_secs(60));
    }
    let stats = fixture.manager.stats();
    assert!(
        fixture
            .manager
            .contains(&id("textures/a.ktx2"), AssetKind::Texture)
    );
    assert_eq!(stats.evictions(), 0);
    assert!(stats.over_budget(Budget::Texture));
    assert_eq!(stats.charge(Budget::Texture).referenced, BYTES);
    assert_eq!(texture.state(), LoadState::Ready);
    assert_eq!(fixture.cache.live_gpu_textures(), 1);
}

/// ENG-062: a texture whose last handle is dropped stays resident for the keep time, and a request within it takes
/// it back without loading again; once the keep time ends, the next F3 releases its entry and frees its GPU
/// texture.
#[test]
fn eng_062_an_unused_texture_is_released_after_its_keep_time_and_its_gpu_texture_freed() {
    let keep = AssetConfig::DEFAULT_KEEP;
    let mut fixture = fixture(AssetConfig::default());
    let texture = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &texture, Duration::ZERO);
    let gpu_texture = texture.texture().unwrap();
    drop(texture);

    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert!(
        fixture
            .manager
            .is_unreferenced(&id("textures/a.ktx2"), AssetKind::Texture)
    );
    assert_eq!(fixture.cache.live_gpu_textures(), 1, "freed before its keep time");
    assert_eq!(fixture.manager.stats().charge(Budget::Texture).referenced, 0);

    // Taken back within the keep time: the same GPU texture, no new load.
    let again = fixture.cache.load(id("textures/a.ktx2"));
    assert_eq!(again.state(), LoadState::Ready);
    assert_eq!(again.texture().unwrap(), gpu_texture);
    assert!(!fixture.cache.has_pending_work());
    drop(again);

    let dropped = Duration::from_secs(2);
    fixture.manager.apply(dropped, Duration::from_secs(60));
    fixture.manager.apply(dropped + keep / 2, Duration::from_secs(60));
    assert_eq!(fixture.cache.live_gpu_textures(), 1);
    fixture.manager.apply(dropped + keep, Duration::from_secs(60));
    assert!(
        !fixture
            .manager
            .contains(&id("textures/a.ktx2"), AssetKind::Texture)
    );
    assert_eq!(
        fixture.cache.live_gpu_textures(),
        0,
        "the GPU texture outlived its entry"
    );
    assert!(!fixture.cache.is_cached(&id("textures/a.ktx2")));
    assert_eq!(fixture.manager.stats().charge(Budget::Texture).charge, 0);
    assert_eq!(fixture.manager.stats().evictions(), 0);
}

/// ENG-064: over its budget, an unused texture is evicted at the next F3, whatever its keep time, and its GPU
/// texture is freed.
#[test]
fn eng_064_an_unused_texture_over_budget_is_evicted_and_its_gpu_texture_freed() {
    let mut fixture = fixture(AssetConfig::default().with_budget(Budget::Texture, BYTES / 2));
    let texture = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &texture, Duration::ZERO);
    drop(texture);
    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert!(
        !fixture
            .manager
            .contains(&id("textures/a.ktx2"), AssetKind::Texture)
    );
    assert_eq!(fixture.manager.stats().evictions(), 1);
    assert_eq!(fixture.cache.live_gpu_textures(), 0);
    assert!(!fixture.cache.is_cached(&id("textures/a.ktx2")));
}

/// TEX-014, ENG-051: while its entry is `queued` or `loading` the texture's handle binds a 1 × 1 placeholder; once
/// uploaded it binds the texture itself, and the entry is ready from the next F3.
#[test]
fn tex_014_a_managed_texture_shows_a_placeholder_while_it_loads() {
    let mut fixture = fixture(AssetConfig::default());
    fixture.gate.store(false, Ordering::Release);
    let texture = fixture.cache.load(id("textures/slow.ktx2"));
    for frame in 0..3 {
        fixture.cache.upload_frame().unwrap();
        fixture
            .manager
            .apply(Duration::from_millis(frame * 16), Duration::from_secs(60));
        assert_eq!(texture.state(), LoadState::Loading);
        let view = texture.view();
        assert_eq!((view.texture().width(), view.texture().height()), (1, 1));
        assert!(texture.texture().is_none());
        assert_eq!(
            entries(&fixture.manager, AssetState::Queued) + entries(&fixture.manager, AssetState::Loading),
            1
        );
    }
    fixture.gate.store(true, Ordering::Release);
    settle(&mut fixture, &texture, Duration::from_millis(64));
    let view = texture.view();
    assert_eq!((view.texture().width(), view.texture().height()), (WIDTH, HEIGHT));
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
}

/// ENG-066, ENG-060: a quality change prepares a resident texture again; until the new version is uploaded the
/// handle keeps the old one and the entry keeps its charge, and from the F3 after it is, the entry is charged the new
/// version's GPU bytes.
#[test]
fn eng_066_a_quality_change_charges_the_new_version_once_it_is_uploaded() {
    use cs_render::{settings::Quality, texture::TextureQualities};

    let mut fixture = fixture(AssetConfig::default());
    let texture = fixture.cache.load(id("textures/mips.ktx2"));
    settle(&mut fixture, &texture, Duration::ZERO);
    let charge = |fixture: &Fixture| fixture.manager.stats().charge(Budget::Texture).charge;
    assert_eq!(charge(&fixture), BYTES + BYTES / 4);
    let old = texture.texture().unwrap();

    assert_eq!(
        fixture
            .cache
            .set_qualities(TextureQualities::uniform(Quality::Medium)),
        1
    );
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(texture.texture().unwrap(), old);
    assert_eq!(charge(&fixture), BYTES + BYTES / 4);

    let deadline = Instant::now() + Duration::from_secs(30);
    while texture.texture().unwrap() == old {
        assert!(
            Instant::now() < deadline,
            "the new version never replaced the old"
        );
        fixture.cache.upload_frame().unwrap();
        fixture.cache.wait_for_worker(Duration::from_millis(50)).ok();
    }
    assert_eq!(charge(&fixture), BYTES + BYTES / 4, "charged before F3");
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(charge(&fixture), BYTES / 4);
    assert_eq!(texture.texture().unwrap().width(), WIDTH / 2);
}

/// ENG-075 step 3, ENG-076: releasing the unreferenced entries releases a texture whose last handle was dropped at
/// once, well within its keep time, and frees its GPU texture; a texture still held stays resident and charged.
#[test]
fn eng_075_076_an_unused_texture_is_released_at_once_and_its_gpu_texture_freed() {
    let mut fixture = fixture(AssetConfig::default().with_keep(Duration::from_secs(3_600)));
    let held = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &held, Duration::ZERO);
    let unused = fixture.cache.load(id("textures/mips.ktx2"));
    settle(&mut fixture, &unused, Duration::ZERO);
    drop(unused);
    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert_eq!(fixture.cache.live_gpu_textures(), 2, "kept for its keep time");

    assert_eq!(fixture.manager.release_unreferenced(), 1);
    assert!(
        !fixture
            .manager
            .contains(&id("textures/mips.ktx2"), AssetKind::Texture)
    );
    assert!(!fixture.cache.is_cached(&id("textures/mips.ktx2")));
    assert_eq!(
        fixture.cache.live_gpu_textures(),
        1,
        "the unused GPU texture is freed"
    );
    assert_eq!(held.state(), LoadState::Ready);
    assert_eq!(
        fixture.manager.stats().charge(Budget::Texture),
        crate::assets::manager::Charge {
            charge: BYTES,
            referenced: BYTES
        }
    );
}

/// ENG-067: a texture is requested with the class its request site set on the cache's ledger, `normal` by default;
/// the class is restored afterwards, and a more urgent request of a texture already requested raises its entry.
#[test]
fn eng_067_a_texture_entry_has_the_class_its_request_site_set() {
    let mut fixture = fixture(AssetConfig::default());
    let class = |fixture: &Fixture, asset: &str| fixture.manager.entry_class(&id(asset), AssetKind::Texture);
    let icon = fixture.cache.load(id("textures/a.ktx2"));
    assert_eq!(class(&fixture, "textures/a.ktx2"), Some(TaskClass::Normal));
    let classes = fixture.classes.clone();
    let window = classes.with(TaskClass::High, || fixture.cache.load(id("textures/mips.ktx2")));
    assert_eq!(class(&fixture, "textures/mips.ktx2"), Some(TaskClass::High));
    assert_eq!(fixture.classes.get(), TaskClass::Normal, "restored");
    let zone = classes.with(TaskClass::Blocking, || fixture.cache.load(id("textures/a.ktx2")));
    assert_eq!(class(&fixture, "textures/a.ktx2"), Some(TaskClass::Blocking));
    drop((icon, window, zone));
}

/// PKG-073, ENG-055, Q-1657: the largest asset read is the same for textures as for every kind: a texture over the
/// manager's configured limit fails with `limit` before it is read, and one within it loads.
#[test]
fn q_1657_a_texture_over_the_configured_largest_asset_fails_with_limit() {
    let size = solid_ktx2([200, 30, 30, 255]).len() as u64;
    let mut refused = fixture(AssetConfig::default().with_max_asset_bytes(size - 1));
    let texture = refused.cache.load(id("textures/a.ktx2"));
    settle(&mut refused, &texture, Duration::ZERO);
    assert_eq!(texture.state(), LoadState::Failed);
    assert_eq!(entries(&refused.manager, AssetState::Failed), 1);
    assert_eq!(refused.manager.stats().failures(Reason::Limit), 1);

    let mut within = fixture(AssetConfig::default().with_max_asset_bytes(size));
    let texture = within.cache.load(id("textures/a.ktx2"));
    settle(&mut within, &texture, Duration::ZERO);
    assert_eq!(texture.state(), LoadState::Ready);
    assert_eq!(within.manager.stats().failures(Reason::Limit), 0);
}

/// ENG-067: a held texture first held as `normal` (an icon the UI's draw list names) and then held by a window as
/// `high` is requested again, so its entry is `high`, still one texture and one entry; a later `normal` hold leaves
/// it `high` and keeps the texture it holds.
#[test]
fn eng_067_a_held_texture_is_raised_by_a_more_urgent_hold() {
    let mut fixture = fixture(AssetConfig::default());
    let classes = fixture.classes.clone();
    let class = |fixture: &Fixture| {
        fixture
            .manager
            .entry_class(&id("textures/a.ktx2"), AssetKind::Texture)
    };
    let mut held = HeldTextures::default();
    held.hold(&mut fixture.cache, &classes, "textures/a.ktx2", TaskClass::Normal)
        .unwrap();
    assert_eq!(class(&fixture), Some(TaskClass::Normal));
    let icon = held.get("textures/a.ktx2").unwrap().clone();

    held.hold(&mut fixture.cache, &classes, "textures/a.ktx2", TaskClass::High)
        .unwrap();
    assert_eq!(class(&fixture), Some(TaskClass::High), "raised by the window");
    let window = held.get("textures/a.ktx2").unwrap().clone();
    let (TextureAsset::Static(icon), TextureAsset::Static(window)) = (icon, window) else {
        panic!("a still texture");
    };
    assert!(window.shares_resource(&icon), "one texture");
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 1, "one entry");
    assert_eq!(classes.get(), TaskClass::Normal, "restored");

    held.hold(&mut fixture.cache, &classes, "textures/a.ktx2", TaskClass::Normal)
        .unwrap();
    assert_eq!(class(&fixture), Some(TaskClass::High), "not lowered");
    let TextureAsset::Static(again) = held.get("textures/a.ktx2").unwrap().clone() else {
        panic!("a still texture");
    };
    assert!(again.shares_resource(&window));
    assert!(
        held.hold(&mut fixture.cache, &classes, "not an id", TaskClass::High)
            .is_err()
    );

    drop((icon, window, again));
    assert!(held.remove("textures/a.ktx2").is_some());
    assert!(held.get("textures/a.ktx2").is_none());
}

/// ENG-051, ENG-042: a texture's load is a task of the manager's pool, and its entry is `loading` from the F3 after the
/// task starts reading, while the read and the preparation run, its handle binding the placeholder; once the cache has
/// uploaded the texture the entry is `ready` from the next F3.
#[test]
fn eng_051_a_texture_entry_is_loading_while_its_task_runs() {
    let mut fixture = fixture(AssetConfig::default());
    fixture.gate.store(false, Ordering::Release);
    let texture = fixture.cache.load(id("textures/slow.ktx2"));
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    let deadline = Instant::now() + Duration::from_secs(30);
    while entries(&fixture.manager, AssetState::Loading) == 0 {
        assert!(Instant::now() < deadline, "the entry never showed `loading`");
        std::thread::sleep(Duration::from_millis(5));
        fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    }
    // The task is still reading: the gate is shut.
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 0);
    assert_eq!(texture.state(), LoadState::Loading);
    let view = texture.view();
    assert_eq!((view.texture().width(), view.texture().height()), (1, 1));
    assert!(
        fixture
            .manager
            .changed()
            .iter()
            .any(|change| change.id == id("textures/slow.ktx2") && change.state == AssetState::Loading),
        "listed at F3"
    );

    fixture.gate.store(true, Ordering::Release);
    settle(&mut fixture, &texture, Duration::from_millis(16));
    assert_eq!(texture.state(), LoadState::Ready);
    assert_eq!(entries(&fixture.manager, AssetState::Loading), 0);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
}

/// ENG-065, Q-1648, Q-1652: while the `texture` budget's charge is above 1.5 × the budget, a `normal` texture request
/// stays queued: its load is not submitted to the pool, its file is not read, and its handle binds the placeholder,
/// over any number of F3s. A later `high` request for it raises the load, which is submitted at once and loads.
#[test]
fn eng_065_a_texture_load_is_held_over_budget_until_a_more_urgent_request_raises_it() {
    let mut fixture = fixture_on(
        AssetConfig::default().with_budget(Budget::Texture, BYTES / 2),
        TaskPool::stepped(1),
        true,
    );
    let first = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &first, Duration::ZERO);
    assert_eq!(fixture.manager.stats().charge(Budget::Texture).charge, BYTES);

    let held = fixture.cache.load(id("textures/mips.ktx2"));
    for frame in 1..4 {
        assert!(!fixture.pool.step(), "a held load is not submitted");
        fixture.cache.upload_frame().unwrap();
        fixture
            .manager
            .apply(Duration::from_millis(frame * 16), Duration::from_secs(60));
    }
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 0, "never read");
    assert_eq!(held.state(), LoadState::Loading);
    let view = held.view();
    assert_eq!((view.texture().width(), view.texture().height()), (1, 1));
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 1);
    assert!(fixture.cache.has_pending_work());

    let classes = fixture.classes.clone();
    let window = classes.with(TaskClass::High, || fixture.cache.load(id("textures/mips.ktx2")));
    assert_eq!(
        fixture
            .manager
            .entry_class(&id("textures/mips.ktx2"), AssetKind::Texture),
        Some(TaskClass::High)
    );
    assert!(
        fixture.pool.step(),
        "raised to `high`, the load is submitted at once"
    );
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 1);
    settle(&mut fixture, &window, Duration::from_millis(64));
    assert_eq!(held.state(), LoadState::Ready);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 2);
}

/// ENG-065, ENG-051: a texture request refused with `limit` (the manager holds `assets.max_entries` entries) has no
/// entry and is never loaded: its handle reads `failed` at once and binds the placeholder, the file is never read and
/// nothing stays pending in the cache, so nothing uncharged reaches the GPU.
#[test]
fn eng_065_a_texture_refused_with_limit_never_loads_and_its_handles_fail() {
    let mut fixture = fixture(AssetConfig::default().with_max_entries(1));
    let first = fixture.cache.load(id("textures/a.ktx2"));
    let refused = fixture.cache.load(id("textures/mips.ktx2"));
    assert_eq!(refused.state(), LoadState::Failed);
    let view = refused.view();
    assert_eq!((view.texture().width(), view.texture().height()), (1, 1));

    settle(&mut fixture, &first, Duration::ZERO);
    let again = fixture.cache.load(id("textures/mips.ktx2"));
    assert_eq!(again.state(), LoadState::Failed);
    fixture.cache.finish_pending(Duration::from_secs(30)).unwrap();
    assert_eq!(refused.state(), LoadState::Failed);
    assert!(refused.texture().is_none());
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 0, "never read");
    assert!(!fixture.cache.has_pending_work());
    assert_eq!(fixture.cache.live_gpu_textures(), 1);
    assert!(
        !fixture
            .manager
            .contains(&id("textures/mips.ktx2"), AssetKind::Texture)
    );
    let stats = fixture.manager.stats();
    assert!(stats.failures(Reason::Limit) >= 1);
    assert_eq!(stats.charge(Budget::Texture).charge, BYTES);
}

/// ENG-040, ENG-042: with the manager's ledger, a texture's read and preparation run on the manager's pool, a
/// `cs-worker-<n>` thread, and the cache starts no worker threads of its own.
#[test]
fn eng_040_a_managed_texture_loads_on_the_pool_and_the_cache_starts_no_threads() {
    let mut fixture = fixture(AssetConfig::default());
    let texture = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &texture, Duration::ZERO);
    assert_eq!(texture.state(), LoadState::Ready);
    let reads = fixture.reads.lock().unwrap().clone();
    assert_eq!(reads.len(), 1, "{reads:?}");
    assert!(reads[0].1.starts_with("cs-worker-"), "{reads:?}");
    assert_eq!(fixture.cache.worker_count(), 0);
}

/// Over the `texture` budget's hold: a fixture on a stepped pool whose `texture` budget is [`BYTES`], with
/// `textures/mips.ktx2` (1.25 × [`BYTES`]) loaded and held, and `textures/a.ktx2` ([`BYTES`]) loaded and held by the
/// returned handle, so the charge, 2.25 × [`BYTES`], is above 1.5 × the budget until `textures/a.ktx2` is dropped and
/// evicted (ENG-064), which leaves 1.25 × [`BYTES`], at or below it.
fn over_hold() -> (Fixture, TextureHandle, TextureHandle) {
    let mut fixture = fixture_on(
        AssetConfig::default().with_budget(Budget::Texture, BYTES),
        TaskPool::stepped(1),
        true,
    );
    let mips = fixture.cache.load(id("textures/mips.ktx2"));
    settle(&mut fixture, &mips, Duration::ZERO);
    let a = fixture.cache.load(id("textures/a.ktx2"));
    settle(&mut fixture, &a, Duration::ZERO);
    assert_eq!(
        fixture.manager.stats().charge(Budget::Texture).charge,
        2 * BYTES + BYTES / 4
    );
    (fixture, mips, a)
}

/// Runs `frames` frames of uploads and F3s from `start` ms, checking each time that nothing reached the pool.
fn hold_frames(fixture: &mut Fixture, start: u64, frames: u64) {
    for frame in start..start + frames {
        assert!(!fixture.pool.step(), "a held task is not submitted");
        fixture.cache.upload_frame().unwrap();
        fixture
            .manager
            .apply(Duration::from_millis(frame * 16), Duration::from_secs(60));
    }
}

/// Runs the pool's stages and uploads until `texture`'s GPU texture is no longer `old`.
fn replaced(fixture: &mut Fixture, texture: &TextureHandle, old: &cs_render::wgpu::Texture) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while texture.texture().as_ref() == Some(old) {
        assert!(
            Instant::now() < deadline,
            "the new version never replaced the old"
        );
        while fixture.pool.step() {}
        fixture.cache.upload_frame().unwrap();
    }
}

/// ENG-065, ENG-066: while the `texture` budget's charge is above 1.5 × the budget, a texture prepared again at
/// another quality, a `normal` task, stays queued: not submitted, not read, the texture keeping its current version,
/// over any number of F3s. The first F3 that finds the charge at or below that submits it, and the new version
/// replaces the old; a held preparation of a texture whose entry is released goes with the entry.
#[test]
fn eng_065_a_quality_change_over_budget_is_held_until_an_f3_under_budget() {
    use cs_render::{settings::Quality, texture::TextureQualities};

    let (mut fixture, mips, a) = over_hold();
    let old = mips.texture().unwrap();
    assert_eq!(
        fixture
            .cache
            .set_qualities(TextureQualities::uniform(Quality::Medium)),
        2
    );
    hold_frames(&mut fixture, 1, 3);
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 1, "not read again");
    assert_eq!(fixture.reads_of("textures/a.ktx2"), 1, "not read again");
    assert_eq!(mips.texture().unwrap(), old);

    // Dropped, `textures/a.ktx2` is evicted at the next F3, its held preparation with it, and the charge falls to
    // 1.25 × the budget: the same F3 submits the other preparation.
    drop(a);
    fixture
        .manager
        .apply(Duration::from_millis(64), Duration::from_secs(60));
    assert_eq!(fixture.manager.stats().evictions(), 1);
    assert!(fixture.pool.step(), "submitted at the first F3 under the hold");
    assert!(
        !fixture.pool.step(),
        "the released entry's preparation is dropped"
    );
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 2);
    assert_eq!(fixture.reads_of("textures/a.ktx2"), 1);
    replaced(&mut fixture, &mips, &old);
    assert_eq!(mips.texture().unwrap().width(), WIDTH / 2);
}

/// ENG-065, Q-1648, Q-1652: a texture's preparation at another quality held over budget is submitted at once when a
/// later `high` request for the texture raises it, while the budget still holds; the new version replaces the old.
#[test]
fn q_1652_a_held_quality_change_is_released_by_a_later_high_request() {
    use cs_render::{settings::Quality, texture::TextureQualities};

    let (mut fixture, mips, a) = over_hold();
    let old = mips.texture().unwrap();
    fixture
        .cache
        .set_qualities(TextureQualities::uniform(Quality::Medium));
    hold_frames(&mut fixture, 1, 2);
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 1);

    let classes = fixture.classes.clone();
    let window = classes.with(TaskClass::High, || fixture.cache.load(id("textures/mips.ktx2")));
    assert!(fixture.pool.step(), "raised to `high`, submitted at once");
    assert!(!fixture.pool.step(), "only the raised texture's");
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 2);
    assert_eq!(fixture.reads_of("textures/a.ktx2"), 1, "still held");
    replaced(&mut fixture, &window, &old);
    assert_eq!(mips.texture().unwrap().width(), WIDTH / 2);
    drop(a);
}

/// TEX-020, ENG-050, ENG-065: a texture sequence is a `texture` entry whose load is its descriptor's read: over the
/// hold, a `normal` sequence stays queued, its descriptor unread and its handle showing the placeholder, over any
/// number of F3s; the first F3 under the hold submits the read, its frames are then requested, and the sequence's
/// entry is ready from the F3 after the descriptor is read.
#[test]
fn eng_065_a_sequence_descriptor_over_budget_is_held_until_an_f3_under_budget() {
    let (mut fixture, _mips, a) = over_hold();
    let sequence = fixture.cache.load_sequence(id(SEQUENCE));
    assert!(fixture.manager.contains(&id(SEQUENCE), AssetKind::Texture));
    hold_frames(&mut fixture, 1, 3);
    assert_eq!(fixture.reads_of(SEQUENCE), 0, "never read");
    assert_eq!(sequence.state(), LoadState::Loading);
    assert!(sequence.frames().is_none());
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 1);

    drop(a);
    fixture
        .manager
        .apply(Duration::from_millis(64), Duration::from_secs(60));
    assert!(fixture.pool.step(), "submitted at the first F3 under the hold");
    assert_eq!(fixture.reads_of(SEQUENCE), 1);
    fixture.cache.upload_frame().unwrap();
    assert_eq!(sequence.frames().map(|frames| frames.len()), Some(2));
    fixture
        .manager
        .apply(Duration::from_millis(80), Duration::from_secs(60));
    assert_eq!(
        fixture
            .manager
            .changed()
            .iter()
            .rfind(|change| change.id == id(SEQUENCE))
            .map(|change| change.state),
        Some(AssetState::Ready)
    );
}

/// TEX-020, Q-1648, Q-1652: a sequence's descriptor read held over budget is submitted at once when a later `high`
/// request for the sequence raises it, while the budget still holds; its frames are then requested with the
/// sequence's class (ENG-053), so they are not held either, and the sequence loads.
#[test]
fn q_1652_a_held_sequence_is_released_by_a_later_high_request_and_its_frames_follow() {
    let (mut fixture, _mips, a) = over_hold();
    let held = fixture.cache.load_sequence(id(SEQUENCE));
    hold_frames(&mut fixture, 1, 2);
    assert_eq!(fixture.reads_of(SEQUENCE), 0);

    let classes = fixture.classes.clone();
    let raised = classes.with(TaskClass::High, || fixture.cache.load_sequence(id(SEQUENCE)));
    assert!(raised.shares_resource(&held));
    assert_eq!(
        fixture.manager.entry_class(&id(SEQUENCE), AssetKind::Texture),
        Some(TaskClass::High)
    );
    assert!(fixture.pool.step(), "raised to `high`, submitted at once");
    assert_eq!(fixture.reads_of(SEQUENCE), 1);

    fixture.cache.upload_frame().unwrap();
    for frame in FRAMES {
        assert_eq!(
            fixture.manager.entry_class(&id(frame), AssetKind::Texture),
            Some(TaskClass::High),
            "{frame} has its sequence's class"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while !held.is_ready() {
        assert!(Instant::now() < deadline, "the sequence never loaded");
        while fixture.pool.step() {}
        fixture.cache.upload_frame().unwrap();
    }
    for frame in FRAMES {
        assert_eq!(fixture.reads_of(frame), 1);
    }
    drop(a);
}

/// Q-1648, ENG-053: a sequence's frames held over budget at the sequence's `normal` class are raised with the
/// sequence: a later `high` request for the sequence submits them at once, while the budget still holds.
#[test]
fn q_1648_a_sequences_held_frames_are_raised_with_the_sequence() {
    let mut fixture = fixture_on(
        AssetConfig::default().with_budget(Budget::Texture, BYTES),
        TaskPool::stepped(1),
        true,
    );
    let mips = fixture.cache.load(id("textures/mips.ktx2"));
    settle(&mut fixture, &mips, Duration::ZERO);
    // Under the hold, the `normal` sequence's descriptor is submitted; a `high` texture's load, submitted after it,
    // runs first and takes the charge over the hold before the descriptor is read.
    let sequence = fixture.cache.load_sequence(id(SEQUENCE));
    let classes = fixture.classes.clone();
    let a = classes.with(TaskClass::High, || fixture.cache.load(id("textures/a.ktx2")));
    assert!(fixture.pool.step());
    assert_eq!(fixture.reads_of("textures/a.ktx2"), 1);
    assert_eq!(fixture.reads_of(SEQUENCE), 0);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !a.is_ready() {
        assert!(Instant::now() < deadline, "never uploaded");
        fixture.cache.upload_frame().unwrap();
    }
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(
        fixture.manager.stats().charge(Budget::Texture).charge,
        2 * BYTES + BYTES / 4
    );
    assert!(fixture.pool.step());
    assert_eq!(fixture.reads_of(SEQUENCE), 1);
    fixture.cache.upload_frame().unwrap();
    assert_eq!(sequence.frames().map(|frames| frames.len()), Some(2));
    for frame in FRAMES {
        assert_eq!(
            fixture.manager.entry_class(&id(frame), AssetKind::Texture),
            Some(TaskClass::Normal)
        );
    }
    hold_frames(&mut fixture, 1, 2);
    for frame in FRAMES {
        assert_eq!(fixture.reads_of(frame), 0, "{frame} is held");
    }

    let raised = classes.with(TaskClass::High, || fixture.cache.load_sequence(id(SEQUENCE)));
    for frame in FRAMES {
        assert_eq!(
            fixture.manager.entry_class(&id(frame), AssetKind::Texture),
            Some(TaskClass::High),
            "{frame} is raised with its sequence"
        );
    }
    assert!(fixture.pool.step(), "submitted at once");
    assert!(fixture.pool.step(), "submitted at once");
    for frame in FRAMES {
        assert_eq!(fixture.reads_of(frame), 1);
    }
    drop((raised, a));
}

/// ENG-051, ENG-066, Q-1652: held texture work refused by the pool when a later `high` request raises it fails as a
/// held load does: a sequence's descriptor read fails its entry with the refusal's reason (`internal` once the pool
/// has quit), listed at the next F3, and its handle reads `failed`; a texture's preparation at another quality is
/// dropped, and the texture keeps its current version, its entry staying ready.
#[test]
fn eng_051_held_texture_work_refused_when_raised_fails_as_a_held_load_does() {
    use cs_render::{settings::Quality, texture::TextureQualities};

    let (mut fixture, mips, a) = over_hold();
    let old = mips.texture().unwrap();
    let sequence = fixture.cache.load_sequence(id(SEQUENCE));
    fixture
        .cache
        .set_qualities(TextureQualities::uniform(Quality::Medium));
    hold_frames(&mut fixture, 1, 2);

    // The pool quits, so the submissions the raises make are refused.
    drop(std::mem::replace(&mut fixture.pool, TaskPool::stepped(1)));
    let classes = fixture.classes.clone();
    let raised = classes.with(TaskClass::High, || fixture.cache.load_sequence(id(SEQUENCE)));
    let window = classes.with(TaskClass::High, || fixture.cache.load(id("textures/mips.ktx2")));
    fixture.cache.upload_frame().unwrap();
    fixture
        .manager
        .apply(Duration::from_millis(48), Duration::from_secs(60));
    assert_eq!(sequence.state(), LoadState::Failed);
    assert!(
        fixture
            .manager
            .changed()
            .contains(&crate::assets::manager::Change {
                id: id(SEQUENCE),
                kind: AssetKind::Texture,
                state: AssetState::Failed,
            })
    );
    assert_eq!(fixture.manager.stats().failures(Reason::Internal), 1);
    assert_eq!(fixture.reads_of(SEQUENCE), 0);
    assert_eq!(fixture.reads_of("textures/mips.ktx2"), 1, "not read again");
    assert_eq!(window.texture().unwrap(), old, "the current version stays");
    assert_eq!(window.state(), LoadState::Ready);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 2);
    drop((raised, a));
}

/// ENG-053, TEX-020: a sequence's frames are requested as its dependencies, so a sequence that names itself as a frame
/// closes a dependency cycle: its entry fails with `dependency` at the next F3, logged under its ID, while its other
/// frame loads. The frame's refused request holds nothing, so the sequence's entry, not holding itself, is released
/// once its last handle goes.
#[test]
fn eng_053_a_sequence_naming_itself_as_a_frame_fails_with_dependency_and_is_released() {
    let mut fixture = fixture_on(AssetConfig::default(), TaskPool::stepped(1), true);
    let sequence = fixture.cache.load_sequence(id(SELF_SEQUENCE));
    let deadline = Instant::now() + Duration::from_secs(30);
    while sequence.frames().is_none() {
        assert!(Instant::now() < deadline, "the descriptor was never read");
        while fixture.pool.step() {}
        fixture.cache.upload_frame().unwrap();
    }
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert!(
        fixture
            .manager
            .changed()
            .contains(&crate::assets::manager::Change {
                id: id(SELF_SEQUENCE),
                kind: AssetKind::Texture,
                state: AssetState::Failed,
            }),
        "{:?}",
        fixture.manager.changed()
    );
    assert_eq!(fixture.manager.stats().failures(Reason::Dependency), 1);
    assert!(fixture.manager.contains(&id(FRAMES[0]), AssetKind::Texture));

    drop(sequence);
    fixture
        .manager
        .apply(Duration::from_millis(16), Duration::from_secs(60));
    assert!(
        !fixture.manager.contains(&id(SELF_SEQUENCE), AssetKind::Texture),
        "released: nothing but its handle held it"
    );
}

/// ENG-085, ENG-086: a texture whose file changed is read and prepared again for its entry; every handle keeps
/// drawing the current version until the new one is uploaded, and from then on draws the new one, through the same
/// handle and slot, its entry charged the new version's bytes. A texture the cache does not hold is not reloaded.
#[test]
fn eng_085_a_changed_texture_replaces_its_version_behind_the_handles_it_has() {
    let pool = threads();
    let manager = AssetManager::with_config(pool.sender(), AssetConfig::default());
    let folder = Arc::new(crate::assets::manager::tests::Folder::default());
    folder.write("textures/a.ktx2", &solid_ktx2([200, 30, 30, 255]));
    let source: Arc<dyn AssetSource> = folder.clone();
    manager.set_source(Arc::clone(&source));
    let failures = ReadFailures::default();
    let mut cache = TextureCache::new(
        GpuDevice::headless().unwrap(),
        TextureCacheConfig::default(),
        texture_reader(source, failures.clone(), manager.read_limit()),
    )
    .unwrap();
    cache.set_ledger(Box::new(ManagedTextures::new(
        manager.clone(),
        TaskClass::Normal,
        failures,
    )));
    let texture = cache.load(id("textures/a.ktx2"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while texture.state() == LoadState::Loading {
        assert!(Instant::now() < deadline, "the first version never loaded");
        cache.upload_frame().unwrap();
        cache.wait_for_worker(Duration::from_millis(50)).ok();
    }
    manager.apply(Duration::ZERO, Duration::from_secs(60));
    let first = texture.texture().unwrap();
    assert_eq!(first.mip_level_count(), 1);
    assert_eq!(manager.stats().charge(Budget::Texture).charge, BYTES);

    folder.write("textures/a.ktx2", &mips_ktx2());
    assert!(cache.reload(&id("textures/a.ktx2")));
    assert!(!cache.reload(&id("textures/other.ktx2")), "not held");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert_eq!(
            texture.state(),
            LoadState::Ready,
            "the current version stays bound"
        );
        if texture.texture().unwrap().mip_level_count() == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the new version never replaced the old"
        );
        cache.upload_frame().unwrap();
        cache.wait_for_worker(Duration::from_millis(50)).ok();
    }
    assert_ne!(texture.texture().unwrap(), first);
    let again = cache.load(id("textures/a.ktx2"));
    assert!(again.shares_resource(&texture), "one slot");
    manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(manager.stats().charge(Budget::Texture).charge, BYTES + BYTES / 4);
    assert_eq!(manager.stats().entries(AssetKind::Texture, AssetState::Ready), 1);
}
