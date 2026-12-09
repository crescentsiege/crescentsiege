use cs_formats::gltf::{AccessorData, AccessorSpec, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene};

use super::*;
use crate::mesh::MeshEntry;

const TIMEOUT: Duration = Duration::from_secs(30);
/// The bytes [`triangle_glb`]'s buffers write: three vertices and three 16-bit indices, padded to the copy alignment.
const TRIANGLE_UPLOAD_BYTES: usize = 3 * MeshVertexLayout::STRIDE + 8;

fn id(text: &str) -> AssetId {
    text.parse().unwrap()
}

/// One indexed triangle with positions only: three vertices and three 16-bit indices, padded to the copy alignment.
fn triangle_glb() -> Vec<u8> {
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

/// What the cache told its ledger, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Told {
    Resident(AssetId, u64),
    Failed(AssetId, String),
}

/// A ledger that records what the cache tells it and keeps every keeper.
#[derive(Debug)]
struct Recording {
    told: Arc<Mutex<Vec<Told>>>,
    keepers: Vec<MeshKeeper>,
}

impl MeshLedger for Recording {
    fn request(&mut self, _id: &AssetId, keeper: MeshKeeper) -> MeshEntry {
        self.keepers.push(keeper);
        MeshEntry {
            hold: MeshHold::new(()),
            new: true,
        }
    }

    fn resident(&mut self, id: &AssetId, asset: &GpuMeshAsset) {
        self.told
            .lock()
            .unwrap()
            .push(Told::Resident(id.clone(), asset.charge()));
    }

    fn failed(&mut self, id: &AssetId, error: &MeshLoadError) {
        self.told
            .lock()
            .unwrap()
            .push(Told::Failed(id.clone(), error.to_string()));
    }
}

/// ENG-051, ENG-055, ENG-056: a mesh whose buffer write fails fails its handles and is told to its entry as failed,
/// and the frame goes on uploading the next mesh, which becomes resident in that same frame. The write is made to
/// fail by giving the mesh being uploaded an empty buffer part, which the upload refuses.
#[test]
fn eng_051_a_mesh_whose_write_fails_fails_and_the_frames_other_uploads_go_on() {
    let bytes = triangle_glb();
    let mut cache = MeshCache::new(
        GpuDevice::headless().unwrap(),
        MeshCacheConfig::default(),
        move |_: &AssetId| Ok::<_, Infallible>(bytes.clone()),
    )
    .unwrap();
    let told = Arc::new(Mutex::new(Vec::new()));
    cache.set_ledger(Box::new(Recording {
        told: Arc::clone(&told),
        keepers: Vec::new(),
    }));
    let broken = cache.load(id("meshes/broken.glb"));
    let next = cache.load(id("meshes/next.glb"));

    // The first mesh starts uploading: one aligned part, the rest waiting for the next frame.
    assert!(cache.wait_for_worker(TIMEOUT).unwrap());
    assert_eq!(
        cache
            .upload_frame_within(&mut UploadBudget::new(ALIGNMENT))
            .unwrap(),
        ALIGNMENT
    );
    assert_eq!(broken.state(), MeshLoadState::Loading);
    // The second mesh is decoded and waits for the upload.
    cache.received = Some(cache.results.recv_timeout(TIMEOUT).unwrap());
    assert_eq!(
        cache.upload_pending_bytes(),
        2 * TRIANGLE_UPLOAD_BYTES - ALIGNMENT
    );

    // The first mesh's next write is refused.
    {
        let slot = cache.uploading.as_ref().and_then(Weak::upgrade).unwrap();
        let mut pending = slot.pending.lock().unwrap();
        let upload = pending.as_mut().unwrap();
        let buffer = upload.buffers.front().unwrap().buffer.clone();
        upload.buffers.push_front(BufferUpload {
            buffer,
            bytes: Vec::new(),
            offset: 0,
        });
    }

    let mut frame = UploadBudget::new(1 << 20);
    let written = cache.upload_frame_within(&mut frame).unwrap();
    assert_eq!(broken.state(), MeshLoadState::Failed);
    assert!(
        matches!(broken.error(), Some(MeshLoadError::Upload(_))),
        "{:?}",
        broken.error()
    );
    assert!(broken.asset().is_none(), "a failed mesh draws nothing");
    assert_eq!(next.state(), MeshLoadState::Ready, "{:?}", next.error());
    assert_eq!(
        written, TRIANGLE_UPLOAD_BYTES,
        "the frame went on with the next mesh"
    );
    let bytes = next.asset().unwrap().charge();
    let told = told.lock().unwrap().clone();
    let [
        Told::Failed(failed, error),
        Told::Resident(resident, resident_bytes),
    ] = told.as_slice()
    else {
        panic!("{told:?}");
    };
    assert_eq!(failed, &id("meshes/broken.glb"));
    assert!(error.contains("upload size 0 bytes"), "{error}");
    assert_eq!(resident, &id("meshes/next.glb"));
    assert_eq!(*resident_bytes, bytes);
    assert!(!cache.has_pending_work());
    assert_eq!(cache.failed_ids(), [id("meshes/broken.glb")]);
}
