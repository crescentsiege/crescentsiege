#[cfg(feature = "gpu")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "gpu")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "gpu")]
use std::time::{Duration, Instant};

#[cfg(feature = "gpu")]
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_MATERIAL, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene,
};
#[cfg(feature = "gpu")]
use cs_formats::texture::{
    ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    write,
};
#[cfg(feature = "gpu")]
use cs_render::{
    GpuDevice, MeshCache, MeshCacheConfig, MeshHandle, MeshLoadState, MeshVertexLayout, TextureCacheConfig,
};

use super::*;
#[cfg(feature = "gpu")]
use crate::assets::manager::tests::Synthetic;
#[cfg(feature = "gpu")]
use crate::assets::manager::{AssetConfig, AssetState, Budget, Charge, Resolved};
#[cfg(feature = "gpu")]
use crate::assets::textures::{ManagedTextures, texture_reader};
#[cfg(feature = "gpu")]
use crate::tasks::{PoolConfig, TaskClass, TaskPool};

/// The GPU bytes of [`triangle_glb`]: three vertices and three 16-bit indices, padded to the copy alignment.
#[cfg(feature = "gpu")]
const BYTES: u64 = 3 * MeshVertexLayout::STRIDE as u64 + 8;

#[cfg(feature = "gpu")]
fn id(text: &str) -> AssetId {
    text.parse().unwrap()
}

/// What `mesh`'s entry is charged: its GPU buffers and the CPU data it keeps (ENG-060, Q-1657).
#[cfg(feature = "gpu")]
fn charge(mesh: &MeshHandle) -> u64 {
    mesh.asset().unwrap().charge()
}

/// A 4 × 4 RGBA8 texture of one colour, without mips.
#[cfg(feature = "gpu")]
fn texture_ktx2() -> Vec<u8> {
    let pixels = [200_u8, 30, 30, 255].repeat(16);
    write(&WriteTexture {
        info: TextureInfo {
            width: 4,
            height: 4,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&pixels],
        global_data: &[],
    })
    .unwrap()
}

/// One indexed triangle with positions only.
#[cfg(feature = "gpu")]
fn triangle_glb() -> Vec<u8> {
    triangle_with(&[])
}

/// [`triangle_glb`] whose primitive's material names `textures` as its first stage's frames (MESH-020, MESH-022),
/// when there are any.
#[cfg(feature = "gpu")]
fn triangle_with(textures: &[&str]) -> Vec<u8> {
    let mut builder = GlbBuilder::new();
    let position = builder
        .add_accessor(
            AccessorSpec::new(
                AccessorData::F32(vec![-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]),
                ElementType::Vec3,
            )
            .vertex()
            .bounds(),
        )
        .unwrap();
    let indices = builder
        .add_accessor(AccessorSpec::new(AccessorData::U16(vec![0, 1, 2]), ElementType::Scalar).index())
        .unwrap();
    let mut primitive = Primitive::default();
    primitive.attributes.insert("POSITION".into(), position);
    primitive.indices = Some(indices);
    if !textures.is_empty() {
        let mut authored = Material::default();
        authored.texture = TextureSource::Frames {
            fps: 10.0,
            frames: textures.iter().map(|id| Some((*id).to_owned())).collect(),
        };
        let mut material = cs_formats::gltf::Material::default();
        material.extensions.insert(CS_MATERIAL.into(), authored.to_json());
        builder.document_mut().materials.push(material);
        builder.require_extension(CS_MATERIAL);
        primitive.material = Some(0);
    }
    let document = builder.document_mut();
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    document.meshes.push(mesh);
    let mut node = Node::default();
    node.mesh = Some(0);
    document.nodes.push(node);
    let mut scene = Scene::default();
    scene.nodes.push(0);
    document.scenes.push(scene);
    builder.finish().unwrap()
}

/// [`Synthetic`], whose reads of `meshes/slow.glb` wait until `gate` opens, recording the name of the thread that
/// makes each read.
#[cfg(feature = "gpu")]
struct Watched {
    inner: Arc<Synthetic>,
    gate: Arc<AtomicBool>,
    threads: Arc<Mutex<Vec<String>>>,
}

#[cfg(feature = "gpu")]
impl AssetSource for Watched {
    fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
        self.inner.resolve(id)
    }

    fn read_asset(&self, id: &AssetId, max_bytes: u64) -> Result<Vec<u8>, Failure> {
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        self.threads.lock().unwrap().push(thread);
        if id.as_str() == "meshes/slow.glb" {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !self.gate.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.inner.read_asset(id, max_bytes)
    }
}

#[cfg(feature = "gpu")]
struct Fixture {
    _pool: TaskPool,
    manager: AssetManager,
    cache: MeshCache,
    /// The texture cache whose textures the meshes' materials name, entries of the same manager.
    textures: TextureCache,
    materials: MeshMaterials,
    classes: RequestClasses,
    source: Arc<Synthetic>,
    /// While shut, reads of `meshes/slow.glb` wait.
    gate: Arc<AtomicBool>,
    /// The names of the threads that read the release, in the order they read.
    threads: Arc<Mutex<Vec<String>>>,
}

/// A mesh cache whose meshes are entries of a manager with `config`, over a release of two meshes, a mesh whose
/// material names two textures, the textures, a mesh that does not parse and a sound; its reads are bounded by the
/// manager's largest asset. A texture cache over the same release and manager shares the request classes. The
/// manager's loads, the caches' included, run on a pool of two worker threads, as in the client; reads of
/// `meshes/slow.glb` wait while the fixture's gate is shut.
#[cfg(feature = "gpu")]
fn fixture(config: AssetConfig) -> Fixture {
    let pool = TaskPool::start(&PoolConfig::new(2, 1_024, 64).unwrap()).unwrap();
    let manager = AssetManager::with_config(pool.sender(), config);
    let source = Arc::new(
        Synthetic::default()
            .with("meshes/a.glb", AssetKind::Mesh, &triangle_glb())
            .with("meshes/b.glb", AssetKind::Mesh, &triangle_glb())
            .with("meshes/slow.glb", AssetKind::Mesh, &triangle_glb())
            .with(
                "meshes/textured.glb",
                AssetKind::Mesh,
                &triangle_with(&["textures/a.ktx2", "textures/b.ktx2"]),
            )
            .with("textures/a.ktx2", AssetKind::Texture, &texture_ktx2())
            .with("textures/b.ktx2", AssetKind::Texture, &texture_ktx2())
            .with("meshes/broken.glb", AssetKind::Mesh, b"not a mesh")
            .with("sounds/a.flac", AssetKind::Sound, b"not a mesh"),
    );
    let gate = Arc::new(AtomicBool::new(true));
    let threads = Arc::new(Mutex::new(Vec::new()));
    let dyn_source: Arc<dyn AssetSource> = Arc::new(Watched {
        inner: Arc::clone(&source),
        gate: Arc::clone(&gate),
        threads: Arc::clone(&threads),
    });
    manager.set_source(Arc::clone(&dyn_source));
    let gpu = GpuDevice::headless().unwrap();
    let texture_reads = ReadFailures::default();
    let mut textures = TextureCache::new(
        gpu.clone(),
        TextureCacheConfig {
            worker_threads: 1,
            ..TextureCacheConfig::default()
        },
        texture_reader(
            Arc::clone(&dyn_source),
            texture_reads.clone(),
            manager.read_limit(),
        ),
    )
    .unwrap();
    let ledger = ManagedTextures::new(manager.clone(), TaskClass::Normal, texture_reads);
    let classes = ledger.classes();
    textures.set_ledger(Box::new(ledger));
    let reads = ReadFailures::default();
    let mut cache = MeshCache::new(
        gpu,
        MeshCacheConfig::default(),
        mesh_reader(dyn_source, reads.clone(), manager.read_limit()),
    )
    .unwrap();
    let materials = MeshMaterials::default();
    cache.set_ledger(Box::new(
        ManagedMeshes::new(manager.clone(), classes.clone(), reads).holding_materials(materials.clone()),
    ));
    Fixture {
        _pool: pool,
        manager,
        cache,
        textures,
        materials,
        classes,
        source,
        gate,
        threads,
    }
}

/// Uploads until `mesh` is resident or failed, then runs F3 at `now`.
#[cfg(feature = "gpu")]
fn settle(fixture: &mut Fixture, mesh: &MeshHandle, now: Duration) {
    fixture.cache.finish(mesh, Duration::from_secs(30)).unwrap();
    fixture.manager.apply(now, Duration::from_secs(60));
}

#[cfg(feature = "gpu")]
fn entries(manager: &AssetManager, state: AssetState) -> usize {
    manager.stats().entries(AssetKind::Mesh, state)
}

/// ENG-050, ENG-060: a mesh request is a `mesh` entry of the asset manager, `queued` until the cache has uploaded it
/// and `ready` from the next F3, charged to the `mesh` budget the GPU bytes its vertex and index buffers were
/// allocated with and the CPU data it keeps (Q-1657), all referenced while its handle lives; a second request shares
/// the entry. A read the release refuses fails the entry with its reason, and a mesh that does not parse with
/// `invalid` (ENG-055); each draws nothing (ENG-056).
#[cfg(feature = "gpu")]
#[test]
fn eng_050_060_a_mesh_request_is_a_mesh_entry_charged_to_the_mesh_budget() {
    let mut fixture = fixture(AssetConfig::default());
    let mesh = fixture.cache.load(id("meshes/a.glb"));
    assert!(fixture.manager.contains(&id("meshes/a.glb"), AssetKind::Mesh));
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 1);

    settle(&mut fixture, &mesh, Duration::ZERO);
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    assert_eq!(mesh.asset().unwrap().gpu_bytes(), BYTES);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
    let stats = fixture.manager.stats();
    assert_eq!(
        stats.charge(Budget::Mesh),
        Charge {
            charge: charge(&mesh),
            referenced: charge(&mesh)
        }
    );
    for budget in Budget::ALL.into_iter().filter(|budget| *budget != Budget::Mesh) {
        assert_eq!(stats.charge(budget).charge, 0, "{}", budget.name());
    }

    let again = fixture.cache.load(id("meshes/a.glb"));
    assert!(again.shares_resource(&mesh));
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
    assert_eq!(fixture.manager.stats().charge(Budget::Mesh).charge, charge(&mesh));

    let missing = fixture.cache.load(id("meshes/missing.glb"));
    settle(&mut fixture, &missing, Duration::ZERO);
    let wrong = fixture.cache.load(id("sounds/a.flac"));
    settle(&mut fixture, &wrong, Duration::ZERO);
    let broken = fixture.cache.load(id("meshes/broken.glb"));
    settle(&mut fixture, &broken, Duration::ZERO);
    let stats = fixture.manager.stats();
    assert_eq!(stats.entries(AssetKind::Mesh, AssetState::Failed), 3);
    assert_eq!(stats.failures(Reason::Missing), 1);
    assert_eq!(stats.failures(Reason::Kind), 1);
    assert_eq!(stats.failures(Reason::Invalid), 1);
    for failed in [&missing, &wrong, &broken] {
        assert!(failed.asset().is_none(), "{} draws nothing", failed.id());
    }
    assert_eq!(stats.charge(Budget::Mesh).charge, charge(&mesh));
}

/// ENG-060, Q-1657: a mesh entry is charged its GPU buffers plus the CPU data the ready mesh keeps: its own record,
/// its glTF document and its materials, which grow with what they hold (a material's texture IDs). The staging data
/// the upload wrote is not charged: the CPU part is far below the packed vertices' size for a large mesh too.
#[cfg(feature = "gpu")]
#[test]
fn q_1657_a_mesh_entry_is_charged_its_gpu_buffers_and_the_cpu_data_it_keeps() {
    let mut fixture = fixture(AssetConfig::default());
    let plain = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &plain, Duration::ZERO);
    let asset = plain.asset().unwrap();
    let cpu = asset.cpu_bytes();
    assert!(
        cpu >= (size_of::<GpuMeshAsset>() + size_of::<cs_render::mesh::GpuMesh>()) as u64
            + cs_render::mesh::document_bytes(&asset.document),
        "{cpu} leaves out the record or the document"
    );
    assert_eq!(asset.charge(), BYTES + cpu);
    assert_eq!(fixture.manager.stats().charge(Budget::Mesh).charge, BYTES + cpu);

    let textured = fixture.cache.load(id("meshes/textured.glb"));
    settle(&mut fixture, &textured, Duration::ZERO);
    let with_materials = textured.asset().unwrap();
    assert_eq!(with_materials.gpu_bytes(), BYTES);
    assert!(
        with_materials.cpu_bytes()
            >= cpu
                + cs_render::mesh::materials_bytes(&with_materials.materials)
                + "textures/a.ktx2textures/b.ktx2".len() as u64,
        "the materials and their texture IDs are charged"
    );
    assert_eq!(
        fixture.manager.stats().charge(Budget::Mesh).charge,
        BYTES + cpu + with_materials.charge()
    );
}

/// ENG-064: a mesh whose handle lives is never evicted, even with its budget below it: it stays resident and charged,
/// and the budget is flagged over (ENG-065).
#[cfg(feature = "gpu")]
#[test]
fn eng_064_a_mesh_in_use_is_not_evicted() {
    let mut fixture = fixture(AssetConfig::default().with_budget(Budget::Mesh, BYTES / 2));
    let mesh = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &mesh, Duration::ZERO);
    for second in [1, 60, 600] {
        fixture
            .manager
            .apply(Duration::from_secs(second), Duration::from_secs(60));
    }
    let stats = fixture.manager.stats();
    assert!(fixture.manager.contains(&id("meshes/a.glb"), AssetKind::Mesh));
    assert_eq!(stats.evictions(), 0);
    assert!(stats.over_budget(Budget::Mesh));
    assert_eq!(stats.charge(Budget::Mesh).referenced, charge(&mesh));
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    assert!(mesh.asset().is_some());
}

/// ENG-062: a mesh whose last handle is dropped stays resident for the keep time, and a request within it takes it
/// back without reading it again; once the keep time ends, the next F3 releases its entry and frees its GPU buffers
/// (the cache's slot, which owns them, is gone).
#[cfg(feature = "gpu")]
#[test]
fn eng_062_an_unused_mesh_is_released_after_its_keep_time_and_its_gpu_buffers_freed() {
    let keep = AssetConfig::DEFAULT_KEEP;
    let mut fixture = fixture(AssetConfig::default());
    let mesh = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &mesh, Duration::ZERO);
    drop(mesh);

    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert!(
        fixture
            .manager
            .is_unreferenced(&id("meshes/a.glb"), AssetKind::Mesh)
    );
    assert!(
        fixture.cache.is_cached(&id("meshes/a.glb")),
        "freed before its keep time"
    );
    assert_eq!(fixture.manager.stats().charge(Budget::Mesh).referenced, 0);

    // Taken back within the keep time: resident at once, not read again.
    let reads = fixture.source.reads();
    let again = fixture.cache.load(id("meshes/a.glb"));
    assert_eq!(again.state(), MeshLoadState::Ready);
    assert!(!fixture.cache.has_pending_work());
    assert_eq!(fixture.source.reads(), reads);
    drop(again);

    let dropped = Duration::from_secs(2);
    fixture.manager.apply(dropped, Duration::from_secs(60));
    fixture.manager.apply(dropped + keep / 2, Duration::from_secs(60));
    assert!(fixture.cache.is_cached(&id("meshes/a.glb")));
    fixture.manager.apply(dropped + keep, Duration::from_secs(60));
    assert!(!fixture.manager.contains(&id("meshes/a.glb"), AssetKind::Mesh));
    assert!(
        !fixture.cache.is_cached(&id("meshes/a.glb")),
        "the GPU buffers outlived their entry"
    );
    assert_eq!(fixture.manager.stats().charge(Budget::Mesh).charge, 0);
    assert_eq!(fixture.manager.stats().evictions(), 0);
}

/// ENG-064: over its budget, an unused mesh is evicted at the next F3, whatever its keep time, and its GPU buffers
/// are freed.
#[cfg(feature = "gpu")]
#[test]
fn eng_064_an_unused_mesh_over_budget_is_evicted_and_its_gpu_buffers_freed() {
    let mut fixture = fixture(AssetConfig::default().with_budget(Budget::Mesh, BYTES / 2));
    let mesh = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &mesh, Duration::ZERO);
    drop(mesh);
    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert!(!fixture.manager.contains(&id("meshes/a.glb"), AssetKind::Mesh));
    assert_eq!(fixture.manager.stats().evictions(), 1);
    assert!(!fixture.cache.is_cached(&id("meshes/a.glb")));
}

/// ENG-075 step 3, ENG-076: releasing the unreferenced entries releases a mesh whose last handle was dropped at once,
/// well within its keep time, and frees its GPU buffers; a mesh still held stays resident and charged.
#[cfg(feature = "gpu")]
#[test]
fn eng_075_076_an_unused_mesh_is_released_at_once_and_its_gpu_buffers_freed() {
    let mut fixture = fixture(AssetConfig::default().with_keep(Duration::from_secs(3_600)));
    let held = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &held, Duration::ZERO);
    let unused = fixture.cache.load(id("meshes/b.glb"));
    settle(&mut fixture, &unused, Duration::ZERO);
    drop(unused);
    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert!(
        fixture.cache.is_cached(&id("meshes/b.glb")),
        "kept for its keep time"
    );

    assert_eq!(fixture.manager.release_unreferenced(), 1);
    assert!(!fixture.manager.contains(&id("meshes/b.glb"), AssetKind::Mesh));
    assert!(
        !fixture.cache.is_cached(&id("meshes/b.glb")),
        "the unused GPU buffers are freed"
    );
    assert_eq!(held.state(), MeshLoadState::Ready);
    assert_eq!(
        fixture.manager.stats().charge(Budget::Mesh),
        Charge {
            charge: charge(&held),
            referenced: charge(&held)
        }
    );
}

/// ENG-067: a mesh is requested with the class its request site set on the ledger's classes, `normal` by default; the
/// class is restored afterwards, and a more urgent request of a mesh already requested raises its entry.
#[cfg(feature = "gpu")]
#[test]
fn eng_067_a_mesh_entry_has_the_class_its_request_site_set() {
    let mut fixture = fixture(AssetConfig::default());
    let class = |fixture: &Fixture, asset: &str| fixture.manager.entry_class(&id(asset), AssetKind::Mesh);
    let other = fixture.cache.load(id("meshes/a.glb"));
    assert_eq!(class(&fixture, "meshes/a.glb"), Some(TaskClass::Normal));
    let classes = fixture.classes.clone();
    let effect = classes.with(TaskClass::High, || fixture.cache.load(id("meshes/b.glb")));
    assert_eq!(class(&fixture, "meshes/b.glb"), Some(TaskClass::High));
    assert_eq!(fixture.classes.get(), TaskClass::Normal, "restored");
    let zone = classes.with(TaskClass::Blocking, || fixture.cache.load(id("meshes/a.glb")));
    assert_eq!(class(&fixture, "meshes/a.glb"), Some(TaskClass::Blocking));
    drop((other, effect, zone));
}

/// PKG-073, ENG-055, Q-1657: a mesh over the manager's largest asset fails with `limit` before it is read, and draws
/// nothing; the limit is the configured one: a manager whose largest asset is the mesh's size or more loads it.
#[cfg(feature = "gpu")]
#[test]
fn q_1657_a_mesh_over_the_configured_largest_asset_fails_with_limit() {
    let size = triangle_glb().len() as u64;
    let mut refused = fixture(AssetConfig::default().with_max_asset_bytes(size - 1));
    let mesh = refused.cache.load(id("meshes/a.glb"));
    settle(&mut refused, &mesh, Duration::ZERO);
    assert_eq!(mesh.state(), MeshLoadState::Failed);
    assert!(mesh.asset().is_none());
    assert_eq!(refused.source.reads(), 0, "refused before it was read");
    let stats = refused.manager.stats();
    assert_eq!(stats.entries(AssetKind::Mesh, AssetState::Failed), 1);
    assert_eq!(stats.failures(Reason::Limit), 1);
    assert_eq!(stats.failures(Reason::Invalid), 0);

    let mut within = fixture(AssetConfig::default().with_max_asset_bytes(size));
    let mesh = within.cache.load(id("meshes/a.glb"));
    settle(&mut within, &mesh, Duration::ZERO);
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    assert_eq!(within.manager.stats().failures(Reason::Limit), 0);
}

/// Uploads textures until none is pending, then runs F3.
#[cfg(feature = "gpu")]
fn settle_textures(fixture: &mut Fixture) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while fixture.textures.has_pending_work() {
        assert!(Instant::now() < deadline, "the textures never finished");
        fixture.textures.upload_frame().unwrap();
        fixture.textures.wait_for_worker(Duration::from_millis(50)).ok();
    }
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
}

/// ENG-053, Q-1657: once a mesh is ready its entry requests the textures its materials name, with the mesh entry's
/// class, through the texture cache (the same `texture` entries the scenes share), and holds them for its lifetime:
/// they are referenced, and not evicted over their budget or released while the mesh entry lives, even with no other
/// holder; when the mesh entry is released they are unreferenced, and released with it.
#[cfg(feature = "gpu")]
#[test]
fn q_1657_a_ready_mesh_entry_holds_its_material_textures_for_its_lifetime() {
    let config = AssetConfig::default()
        .with_keep(Duration::from_secs(3_600))
        .with_budget(Budget::Texture, 1);
    let mut fixture = fixture(config);
    let textures = [id("textures/a.ktx2"), id("textures/b.ktx2")];
    let mesh = fixture
        .classes
        .clone()
        .with(TaskClass::High, || fixture.cache.load(id("meshes/textured.glb")));
    settle(&mut fixture, &mesh, Duration::ZERO);
    assert_eq!(
        fixture
            .materials
            .hold(&fixture.manager, &mut fixture.textures, &fixture.classes),
        1
    );
    assert_eq!(fixture.classes.get(), TaskClass::Normal, "the class is restored");
    settle_textures(&mut fixture);
    for texture in &textures {
        assert!(fixture.manager.contains(texture, AssetKind::Texture), "{texture}");
        assert!(
            !fixture.manager.is_unreferenced(texture, AssetKind::Texture),
            "{texture}"
        );
        assert_eq!(
            fixture.manager.entry_class(texture, AssetKind::Texture),
            Some(TaskClass::High),
            "{texture} has the mesh entry's class"
        );
    }
    assert_eq!(
        fixture
            .manager
            .stats()
            .entries(AssetKind::Texture, AssetState::Ready),
        2
    );

    // Over the texture budget with nothing else holding them: the mesh entry's hold keeps them, also while the mesh
    // entry is unreferenced and kept for its keep time.
    drop(mesh);
    for second in [1, 60, 600] {
        fixture
            .manager
            .apply(Duration::from_secs(second), Duration::from_secs(60));
    }
    assert!(fixture.manager.stats().over_budget(Budget::Texture));
    assert!(
        fixture
            .manager
            .is_unreferenced(&id("meshes/textured.glb"), AssetKind::Mesh)
    );
    for texture in &textures {
        assert!(
            fixture.manager.contains(texture, AssetKind::Texture),
            "{texture} was evicted"
        );
        assert!(
            !fixture.manager.is_unreferenced(texture, AssetKind::Texture),
            "{texture}"
        );
    }
    assert_eq!(fixture.manager.stats().evictions(), 0);

    // Released with the mesh entry.
    assert_eq!(fixture.manager.release_unreferenced(), 3);
    assert!(
        !fixture
            .manager
            .contains(&id("meshes/textured.glb"), AssetKind::Mesh)
    );
    for texture in &textures {
        assert!(
            !fixture.manager.contains(texture, AssetKind::Texture),
            "{texture} outlived the mesh entry"
        );
    }
    assert_eq!(fixture.manager.stats().charge(Budget::Texture).charge, 0);
}

/// ENG-053: a mesh whose entry was released before its textures were requested requests none, and a mesh whose
/// materials name no texture holds nothing.
#[cfg(feature = "gpu")]
#[test]
fn eng_053_a_mesh_without_an_entry_or_textures_requests_none() {
    let mut fixture = fixture(AssetConfig::default());
    let plain = fixture.cache.load(id("meshes/a.glb"));
    settle(&mut fixture, &plain, Duration::ZERO);
    let textured = fixture.cache.load(id("meshes/textured.glb"));
    settle(&mut fixture, &textured, Duration::ZERO);
    drop(textured);
    fixture
        .manager
        .apply(Duration::from_secs(1), Duration::from_secs(60));
    assert_eq!(fixture.manager.release_unreferenced(), 1);
    assert_eq!(
        fixture
            .materials
            .hold(&fixture.manager, &mut fixture.textures, &fixture.classes),
        0
    );
    assert!(!fixture.textures.has_pending_work());
    assert!(
        !fixture
            .manager
            .contains(&id("textures/a.ktx2"), AssetKind::Texture)
    );
}

/// ENG-055: a mesh failure its read did not note has `invalid` when the format refuses the mesh, its buffers exceed
/// the device's limit or the upload refuses a buffer write, and `internal` when the worker panicked or stopped.
#[test]
fn eng_055_a_mesh_upload_failure_is_invalid() {
    let upload = MeshLoadError::Upload(cs_render::resources::UploadSizeError { bytes: 0, budget: 4 });
    assert_eq!(failure_reason(&upload), Reason::Invalid);
    assert_eq!(
        failure_reason(&MeshLoadError::BufferSize { bytes: 8, max: 4 }),
        Reason::Invalid
    );
    assert_eq!(
        failure_reason(&MeshLoadError::Loader("worker panicked".into())),
        Reason::Internal
    );
    assert_eq!(failure_reason(&MeshLoadError::Disconnected), Reason::Internal);
}

/// ENG-051, ENG-042: a mesh's load is a task of the manager's pool, and its entry is `loading` from the F3 after the
/// task starts reading, while the read and the decoding run, its handle drawing nothing yet; once the cache has
/// uploaded the mesh the entry is `ready` from the next F3.
#[cfg(feature = "gpu")]
#[test]
fn eng_051_a_mesh_entry_is_loading_while_its_task_runs() {
    let mut fixture = fixture(AssetConfig::default());
    fixture.gate.store(false, Ordering::Release);
    let mesh = fixture.cache.load(id("meshes/slow.glb"));
    fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    let deadline = Instant::now() + Duration::from_secs(30);
    while entries(&fixture.manager, AssetState::Loading) == 0 {
        assert!(Instant::now() < deadline, "the entry never showed `loading`");
        std::thread::sleep(Duration::from_millis(5));
        fixture.manager.apply(Duration::ZERO, Duration::from_secs(60));
    }
    // The task is still reading: the gate is shut.
    assert_eq!(entries(&fixture.manager, AssetState::Queued), 0);
    assert_eq!(mesh.state(), MeshLoadState::Loading);
    assert!(mesh.asset().is_none());

    fixture.gate.store(true, Ordering::Release);
    settle(&mut fixture, &mesh, Duration::from_millis(16));
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    assert_eq!(entries(&fixture.manager, AssetState::Loading), 0);
    assert_eq!(entries(&fixture.manager, AssetState::Ready), 1);
}

/// ENG-065, ENG-051: a mesh request refused with `limit` (the manager holds `assets.max_entries` entries) has no entry
/// and is never loaded: its handle reads `failed` at once and draws nothing, the file is never read, and nothing stays
/// pending in the cache, so no uncharged buffers reach the GPU.
#[cfg(feature = "gpu")]
#[test]
fn eng_065_a_mesh_refused_with_limit_never_loads_and_its_handles_fail() {
    let mut fixture = fixture(AssetConfig::default().with_max_entries(1));
    let first = fixture.cache.load(id("meshes/a.glb"));
    let refused = fixture.cache.load(id("meshes/b.glb"));
    assert_eq!(refused.state(), MeshLoadState::Failed);
    assert!(
        matches!(refused.error(), Some(MeshLoadError::Refused)),
        "{:?}",
        refused.error()
    );
    assert_eq!(failure_reason(refused.error().unwrap()), Reason::Limit);

    settle(&mut fixture, &first, Duration::ZERO);
    let again = fixture.cache.load(id("meshes/b.glb"));
    assert!(again.shares_resource(&refused));
    assert!(!fixture.cache.has_pending_work());
    assert_eq!(fixture.source.reads(), 1, "only the first mesh was read");
    assert!(refused.asset().is_none());
    assert_eq!(refused.state(), MeshLoadState::Failed);
    assert!(!fixture.manager.contains(&id("meshes/b.glb"), AssetKind::Mesh));
    let stats = fixture.manager.stats();
    assert!(stats.failures(Reason::Limit) >= 1);
    assert_eq!(stats.charge(Budget::Mesh).charge, charge(&first));
}

/// ENG-040, ENG-042: with the manager's ledgers, as the client attaches them, a mesh's and a texture's reads and
/// preparation run on the manager's pool, `cs-worker-<n>` threads, and neither cache starts worker threads of its own
/// (no `mesh-worker`, no `cs-tex-worker-<n>`).
#[cfg(feature = "gpu")]
#[test]
fn eng_040_managed_meshes_and_textures_load_on_the_pool_and_the_caches_start_no_threads() {
    let mut fixture = fixture(AssetConfig::default());
    let mesh = fixture.cache.load(id("meshes/a.glb"));
    let texture = fixture.textures.load(id("textures/a.ktx2"));
    settle(&mut fixture, &mesh, Duration::ZERO);
    settle_textures(&mut fixture);
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    assert!(texture.is_ready());
    let threads = fixture.threads.lock().unwrap().clone();
    assert_eq!(threads.len(), 2, "{threads:?}");
    assert!(
        threads.iter().all(|thread| thread.starts_with("cs-worker-")),
        "{threads:?}"
    );
    assert_eq!(fixture.cache.worker_count(), 0, "no mesh-worker");
    assert_eq!(fixture.textures.worker_count(), 0, "no cs-tex-worker-<n>");
}
