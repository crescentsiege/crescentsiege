//! Synthetic scene shared by the shape integration tests and fuzz target.

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_COLLISION, CS_MATERIAL, CS_PART,
    CS_PROGRESSIVE_MESH, CS_SHAPE, Channel, ElementType, GlbBuilder, Material, Mesh, Node, Primitive, Scene,
    TargetPath,
};
use cs_formats::mesh::collision::CollisionKind;
use cs_formats::mesh::{self, LodEntry, Step, TextureSource};
use cs_formats::shape::{DEFAULT_RETARGET_MAX, PartBehavior, ShapeRoot, Sway};

pub fn builder(compressed: bool) -> GlbBuilder {
    let mut b = GlbBuilder::new();
    let positions = AccessorSpec::new(
        AccessorData::F32(vec![0., 0., 0., 2., 0., 0., 0., 2., 0., 2., 2., 0.]),
        ElementType::Vec3,
    )
    .vertex()
    .bounds();
    let positions = b
        .add_accessor(if compressed {
            positions.meshopt(MeshoptMode::Attributes, MeshoptFilter::None)
        } else {
            positions
        })
        .unwrap();
    let indices = AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index();
    let indices = b
        .add_accessor(if compressed {
            indices.meshopt(MeshoptMode::Triangles, MeshoptFilter::None)
        } else {
            indices
        })
        .unwrap();
    let step = Step {
        indices_added: 3,
        vertices_added: 1,
        positions_start: 0,
        positions_count: 0,
        collapse_target: 0,
        must_continue: false,
    };
    let steps = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(mesh::steps_to_words(&[step])),
            ElementType::Scalar,
        ))
        .unwrap();
    let lod = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(mesh::lod_to_words(&[
                LodEntry {
                    distance_value: 0.0,
                    vertex_count: 4,
                },
                LodEntry {
                    distance_value: 20.0,
                    vertex_count: 3,
                },
            ])),
            ElementType::Scalar,
        ))
        .unwrap();

    let mut primitive = Primitive::default();
    primitive.attributes.insert("POSITION".into(), positions);
    primitive.indices = Some(indices);
    let mut mesh = Mesh::default();
    let mut render = primitive.clone();
    render.material = Some(0);
    render.extensions.insert(
        CS_PROGRESSIVE_MESH.into(),
        Value::Object(Object::from([
            ("min_vertices".into(), Value::uint(3)),
            ("min_indices".into(), Value::uint(3)),
            ("steps".into(), Value::uint(u64::from(steps))),
            ("lod".into(), Value::uint(u64::from(lod))),
        ])),
    );
    mesh.primitives.push(render);

    let mut solid = Mesh::default();
    let mut solid_primitive = primitive.clone();
    solid_primitive
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Solid.to_json());
    solid.primitives.push(solid_primitive);

    let mut climb = Mesh::default();
    primitive
        .extensions
        .insert(CS_COLLISION.into(), CollisionKind::Climb.to_json());
    climb.primitives.push(primitive);

    let mut material = Material::default();
    let mut classic = mesh::Material::default();
    classic.texture = TextureSource::Frames {
        frames: vec![
            Some("textures/a.ktx2".into()),
            None,
            Some("textures/c.ktx2".into()),
        ],
        fps: 4.0,
    };
    material.extensions.insert(CS_MATERIAL.into(), classic.to_json());

    let mut root = Node::default();
    root.translation = Some([-5., -6., -7.]);
    root.children = vec![1, 2, 3, 4];
    root.extensions.insert(
        CS_SHAPE.into(),
        ShapeRoot {
            collision: Some(4),
            climb: Some(5),
        }
        .to_json(),
    );

    let mut regular = Node::default();
    regular.mesh = Some(0);
    let mut billboard = regular.clone();
    billboard.translation = Some([2., 0., 0.]);
    billboard.extensions.insert(
        CS_PART.into(),
        PartBehavior {
            face_camera_y: true,
            sway: None,
        }
        .to_json(),
    );
    let mut wind = regular.clone();
    wind.translation = Some([0., 0., 2.]);
    wind.extensions.insert(
        CS_PART.into(),
        PartBehavior {
            face_camera_y: false,
            sway: Some(Sway {
                angles: [std::f32::consts::PI; 3],
                retarget_max: DEFAULT_RETARGET_MAX,
            }),
        }
        .to_json(),
    );
    let mut solid_node = Node::default();
    solid_node.mesh = Some(1);
    solid_node.translation = Some([100., 0., 0.]);
    let mut climb_node = Node::default();
    climb_node.mesh = Some(2);

    let mut scene = Scene::default();
    scene.nodes = vec![0, 5];

    let mut anim = Animation::default();
    for (index, (path, times, kind, output)) in [
        (
            TargetPath::Translation,
            vec![0.0, 2.0],
            ElementType::Vec3,
            vec![10., 0., 0., 14., 4., 0.],
        ),
        (
            TargetPath::Rotation,
            vec![0.0, 2.0],
            ElementType::Vec4,
            vec![0., 0., 0., 1., 0., -3.0f32.sqrt() / 2., 0., -0.5],
        ),
        (
            TargetPath::Scale,
            vec![0.5, 1.5],
            ElementType::Vec3,
            vec![1., 1., 1., 3., 1., 1.],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut sampler = AnimationSampler::default();
        sampler.input = b
            .add_accessor(AccessorSpec::new(AccessorData::F32(times), ElementType::Scalar).bounds())
            .unwrap();
        sampler.output = b
            .add_accessor(AccessorSpec::new(AccessorData::F32(output), kind))
            .unwrap();
        anim.samplers.push(sampler);
        let mut channel = Channel::default();
        channel.sampler = index as u32;
        channel.target.node = Some(0);
        channel.target.path = path;
        anim.channels.push(channel);
    }

    let doc = b.document_mut();
    doc.meshes = vec![mesh, solid, climb];
    doc.materials.push(material);
    doc.nodes = vec![root, regular, billboard, wind, solid_node, climb_node];
    doc.scenes.push(scene);
    doc.scene = Some(0);
    doc.animations.push(anim);
    b.require_extension(CS_MATERIAL);
    b.require_extension(CS_PROGRESSIVE_MESH);
    b
}
