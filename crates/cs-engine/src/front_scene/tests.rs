use std::{collections::BTreeMap, time::Duration};
#[cfg(feature = "gpu")]
use std::{fs, path::Path, sync::Arc};

#[cfg(feature = "gpu")]
use cs_pack_core::Limits;
#[cfg(feature = "gpu")]
use cs_platform::{config::Registry, window::PixelSize};
use cs_profile::engine::front::CameraPath;
use cs_render::shading::{Light, LightKind};
#[cfg(feature = "gpu")]
use cs_render::{GpuDevice, OffscreenTarget, RenderSettings};
use glam::Vec3;

use super::{SelectCamera, SelectDescriptor, presentation::SelectZone};
#[cfg(feature = "gpu")]
use super::{SelectScene, SelectVideo, SlotSummary};
#[cfg(feature = "gpu")]
use crate::assets::{Assets, RuntimeProfile, supported_formats};

const SLOTS: &str = "
[[slots]]
index = 0
position = [13, 0, 11]
spot_from = [0, 3, 0]
heading = 0.5
create_heading = 0
[[slots]]
index = 1
position = [17, 0, 11]
spot_from = [0, 4, -1]
heading = 0.5
create_heading = 0
[[slots]]
index = 2
position = [20, 0, 11]
spot_from = [0, 3, 0]
heading = 0
create_heading = 0
";

fn synthetic_path(eye_count: u16, look_count: u16, offset: f32) -> CameraPath {
    CameraPath {
        keys_per_second: 30.0,
        eye: (0..eye_count)
            .map(|n| [offset + 0.25 * f32::from(n), 1.0, 7.0])
            .collect(),
        look_at: (0..look_count)
            .map(|n| [offset + 0.25 * f32::from(n), 1.0, 0.0])
            .collect(),
        up: [0.1, 1.0, 0.0],
    }
}

pub(super) fn motion(document: &str) -> SelectCamera {
    let descriptor = SelectDescriptor {
        id: "synthetic".into(),
        data: toml::from_str(&format!("{document}\n{SLOTS}")).unwrap(),
    };
    SelectCamera::with_paths(
        descriptor,
        BTreeMap::from([
            ("opening".into(), synthetic_path(180, 150, 0.0)),
            ("move_a".into(), synthetic_path(120, 120, 30.0)),
            ("move_b".into(), synthetic_path(90, 90, 60.0)),
        ]),
    )
}

const MOVES: &str = "
[[moves]]
from = 0
to = 1
path = 'move_a'
[[moves]]
from = 1
to = 2
path = 'move_b'
";

#[test]
fn gst_081_select_fog_sets_absolute_distances_and_keeps_the_environment_sky() {
    use cs_formats::environment::{Colour, FogMeasure};
    use cs_world::environment::{Environment, FogCurve, PresentationRandom, Settings, ZoneHolds};

    let asset = cs_formats::environment::parse(
        "sample.csenv",
        include_bytes!("../../../cs-testdata/fixtures/world/synthetic.csenv"),
        86_400,
    )
    .unwrap();
    let camera = motion("fog = { colour = 0xFF405060, start = 40, end = 540 }");
    let select = SelectZone::new(&camera, Some(80));
    let mut environment = Environment::load(
        asset,
        Settings::default(),
        0.0,
        ZoneHolds::default(),
        None,
        select.environment_camera(),
        &mut PresentationRandom::new(0),
    )
    .unwrap();
    environment.carry_visibility(0.5);
    let mut frame = environment.frame(80.0);
    let sky = (frame.sky_colour, frame.fog_colour);
    frame.fog.measure = FogMeasure::Depth;
    frame.fog.curve = FogCurve::Exp { density: 0.1 };
    let default = frame.fog;
    SelectZone::new(&motion(""), None).fog(&mut frame.fog);
    assert_eq!(frame.fog, default);
    select.fog(&mut frame.fog);
    assert_eq!(frame.far_plane, 40.0);
    assert_eq!(frame.fog.measure, FogMeasure::Depth);
    assert_eq!(frame.fog.colour, [64, 80, 96]);
    assert_eq!(
        frame.fog.curve,
        FogCurve::Linear {
            start: 40.0,
            end: 540.0
        }
    );
    assert_ne!(frame.fog_colour, Colour([64, 80, 96, 255]));
    assert_eq!((frame.sky_colour, frame.fog_colour), sky);
    let zone_lights = cs_world::zone::LightSlots::new(&[], 0, 0.0);
    let lighting = cs_render::world::objects::SceneLighting::from_slots(&frame, &zone_lights);
    assert_eq!(lighting.fog.colour, [64.0 / 255.0, 80.0 / 255.0, 96.0 / 255.0]);
}

#[test]
fn t_gst_09_camera_holds_last_key_opening_and_escape() {
    for before in ["start", "end"] {
        let mut camera = motion(&format!(
            "opening = 'opening'\ncamera_before_opening = '{before}'\n{MOVES}"
        ));
        assert!(camera.playing());
        assert_eq!(camera.pose().eye.x, if before == "end" { 44.75 } else { 0.0 });
        camera.advance(Duration::from_millis(16));
        assert_eq!(camera.path(), Some(("opening", 0.0)));
        let mut previous = 0.0;
        for (time, eye_x, look_x) in [
            (0.0, 0.0, 0.0),
            (1.5, 11.25, 11.25),
            (3.0, 22.5, 22.5),
            (5.99, 44.75, 37.25),
            (7.0, 44.75, 37.25),
        ] {
            camera.advance(Duration::from_secs_f64(time - previous));
            previous = time;
            assert!(camera.pose().eye.distance(Vec3::new(eye_x, 1.0, 7.0)) < 1e-4);
            assert!(camera.pose().look_at.distance(Vec3::new(look_x, 1.0, 0.0)) < 1e-4);
            assert_eq!(camera.pose().up, Vec3::new(0.1, 1.0, 0.0));
            assert_eq!(camera.playing(), time < 6.0);
        }
        assert!(camera.move_to(1));
        assert_eq!(camera.in_view(), Some(1));
        assert!(camera.playing());
        assert!(!camera.move_to(2));
        assert!(camera.finish_path());
        assert_eq!(camera.path(), Some(("move_a", 4.0)));
        assert_eq!(camera.pose().eye.x, 59.75);
        assert!(!camera.playing());
        assert!(camera.move_to(2));
        camera.advance(Duration::from_secs(3));
        assert_eq!(camera.path(), Some(("move_b", 3.0)));
        assert!(!camera.playing());
        assert!(camera.move_to(1));
        assert_eq!(
            camera.pose().eye.x,
            59.75,
            "use an incoming path when the directed move is absent"
        );
        assert!(camera.move_to(0));
        assert_eq!(camera.pose().eye.x, 44.75);
    }

    let mut camera = motion("opening = 'opening'");
    assert!(camera.finish_path());
    assert_eq!(camera.pose().eye.x, 44.75);
    let mut camera = motion("create_order = [2, 1, 0]");
    let pose = camera.pose();
    assert_eq!(camera.in_view(), Some(2));
    assert!(camera.move_to(0));
    assert_eq!(camera.pose(), pose, "without an incoming path the camera stays");
}

#[test]
fn gst_084_opening_uses_first_slot_then_targets_the_next_slot_immediately() {
    let mut camera = motion(&format!(
        "opening = 'opening'\ncamera_before_opening = 'end'\nfirst_slot = 1\ncreate_order = [2, 0, 1]\n{MOVES}"
    ));
    assert_eq!(camera.in_view(), Some(1));
    assert_eq!(camera.pose().eye.x, 44.75);
    camera.advance(Duration::from_millis(16));
    assert_eq!(camera.in_view(), Some(1));
    assert_eq!(camera.pose().eye.x, 0.0);
    assert!(camera.finish_path());
    assert!(camera.move_to(2));
    assert_eq!(camera.in_view(), Some(2));
    assert!(camera.playing());
    assert_eq!(motion("create_order = [2, 0, 1]").in_view(), Some(2));
}

#[test]
fn gst_086_lights_replace_previous_scene_lights_and_stop_at_eight() {
    let camera =
        motion("lights = [{kind='point', diffuse=[1,0,0,1]}, {kind='point', diffuse=[0,1,0,1]}]\nspot = {}");
    let presentation = SelectZone::new(&camera, None);
    let environment = Light {
        kind: LightKind::Directional { direction: Vec3::Y },
        diffuse: [0.25; 3],
        ambient: [0.0; 3],
        specular: [0.0; 3],
    };
    let mut lights = vec![environment; 6];
    presentation.lights(&mut lights, 6);
    assert_eq!(lights.len(), 8);
    assert!(lights[..6].iter().all(|light| light.diffuse == [0.25; 3]));
    assert_eq!(lights[6].diffuse, [1.0, 0.0, 0.0]);
    assert_eq!(lights[7].diffuse, [0.0, 1.0, 0.0]);

    presentation.lights(&mut lights, 1);
    assert_eq!(lights.len(), 4);
    assert_eq!(lights[1].diffuse, [1.0, 0.0, 0.0]);
    assert_eq!(lights[2].diffuse, [0.0, 1.0, 0.0]);
    assert!(matches!(lights[3].kind, LightKind::Spot { .. }));
}

fn inner(camera: &SelectCamera) -> f32 {
    let LightKind::Spot { inner, .. } = camera.spot().unwrap().kind else {
        panic!("expected spot")
    };
    inner
}

#[test]
fn t_gst_09_spot_at_30_and_144_fps_and_renderer_light_order() {
    for fps in [30, 144] {
        for (units, rate, one_step) in [("second", 0.6, 0.6 / f64::from(fps)), ("frame", 0.02, 0.02)] {
            let mut camera = motion(&format!(
                "opening = 'opening'\nspot = {{ open_per = '{units}', open_rate = {rate}, colour = 0xFF4080C0, range = 9, attenuation = [1, 2, 3], falloff = 4, outer = 1.25 }}\n{MOVES}"
            ));
            let dt = Duration::from_secs_f64(1.0 / f64::from(fps));
            camera.advance(dt);
            camera.advance(dt);
            assert_eq!(inner(&camera), 0.0);
            assert!(camera.finish_path());
            for n in 1..=fps {
                camera.advance(dt);
                let expected = (f64::from(n) * one_step).min(0.5) as f32;
                assert!((inner(&camera) - expected).abs() < 1e-6);
            }
            assert!(camera.move_to(1));
            assert_eq!(inner(&camera), 0.0);
            assert!(camera.finish_path());
            assert!(camera.choose());
            assert_eq!(inner(&camera), 0.5);

            let presentation = SelectZone::new(&camera, None);
            let environment = Light {
                kind: LightKind::Directional { direction: Vec3::Y },
                diffuse: [0.1; 3],
                specular: [0.0; 3],
                ambient: [0.0; 3],
            };
            let mut lights = vec![environment; 8];
            presentation.lights(&mut lights, 3);
            assert_eq!(lights.len(), 4);
            let spot = lights.last().unwrap();
            let LightKind::Spot {
                position,
                direction,
                range,
                attenuation,
                inner,
                outer,
                falloff,
            } = spot.kind
            else {
                panic!("spot should be passed to renderer")
            };
            assert_eq!(position, Vec3::new(17.0, 4.0, 10.0));
            assert_eq!(direction, Vec3::new(0.0, -4.0, 1.0).normalize());
            assert_eq!(
                (range, attenuation, inner, outer, falloff),
                (9.0, [1.0, 2.0, 3.0], 0.5, 1.25, 4.0)
            );
            assert_eq!(spot.diffuse, [64.0 / 255.0, 128.0 / 255.0, 192.0 / 255.0]);
        }
    }

    let camera = motion(
        "
        environment_lights = false
        lights = [{ kind = 'directional', diffuse = [1, 0, 0, 1] },
                  { kind = 'point', diffuse = [0, 1, 0, 1] }]
        spot = {}
    ",
    );
    let mut lights = vec![camera.spot().unwrap(); 5];
    SelectZone::new(&camera, None).lights(&mut lights, 3);
    assert_eq!(lights.len(), 3);
    assert_eq!(lights[0].diffuse, [1.0, 0.0, 0.0]);
    assert_eq!(lights[1].diffuse, [0.0, 1.0, 0.0]);
    assert!(matches!(lights[2].kind, LightKind::Spot { .. }));
}

#[cfg(feature = "gpu")]
#[test] // Q-304: the authored directional lights contribute their summed ambient.
fn t_gst_09_select_scene_uses_both_authored_ambient_lights() {
    use cs_render::{
        Color, RenderOptions,
        material::{Material, MaterialViews},
        passes::{ClassicRenderer, Draw, DrawKind, DrawRange},
        shading::{Camera, Mat4, Scene, Vertex},
    };
    use wgpu::util::DeviceExt as _;

    let select = motion(
        r#"
        environment_lights = false
        lights = [
            { kind = 'directional', direction = [0, -1, 0], diffuse = [0.8, 0.8, 0.8, 1], ambient = [0.56, 0.56, 0.56, 1] },
            { kind = 'directional', direction = [0, 1, 0], diffuse = [0.5, 0.5, 0.5, 1], ambient = [0.35, 0.35, 0.35, 1] },
        ]
    "#,
    );
    let mut lights = vec![Light {
        kind: LightKind::Directional {
            direction: Vec3::NEG_Z,
        },
        diffuse: [0.8; 3],
        ambient: [0.8; 3],
        specular: [0.0; 3],
    }];
    SelectZone::new(&select, None).lights(&mut lights, 1);
    assert_eq!(lights.len(), 2);
    assert_eq!(lights[0].ambient, [0.56; 3]);
    assert_eq!(lights[1].ambient, [0.35; 3]);

    let gpu = GpuDevice::headless().unwrap();
    let size = PixelSize::new(16, 16);
    let options = RenderOptions::default();
    let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
    let target = renderer.create_target(size).unwrap();
    let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
    let scene = Scene {
        camera: Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.0, 1.0, 0.1, 10.0).unwrap(),
        ambient: [0.0; 3],
        fog: None,
        lighting: Default::default(),
    };
    // The triangle faces the camera and is perpendicular to both lights' diffuse directions.
    let vertices: Vec<_> = [[-0.8, -0.8, -1.0], [0.8, -0.8, -1.0], [0.0, 0.8, -1.0]]
        .into_iter()
        .flat_map(|position| {
            Vertex {
                position,
                normal: [0.0, 0.0, 1.0],
                ..Vertex::default()
            }
            .to_bytes()
        })
        .collect();
    let buffer = gpu
        .device()
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &vertices,
            usage: wgpu::BufferUsages::VERTEX,
        });
    let mut material = Material::default();
    material.two_sided = true;
    let mut frame = renderer.begin_frame_with_lights(scene, Default::default(), Default::default(), &lights);
    frame
        .submit(Draw {
            vertices: buffer.slice(..),
            range: DrawRange::Vertices(0..3),
            material: &material,
            textures: &MaterialViews::default(),
            model: Mat4::IDENTITY,
            sort_position: Vec3::NEG_Z,
            lights: &[],
            kind: DrawKind::Shape,
        })
        .unwrap();
    let prepared = target.prepare(frame, Color::TRANSPARENT, |_, _| {}).unwrap();
    output
        .render(Color::TRANSPARENT, |pass| prepared.present(pass))
        .unwrap();
    let image = output.read_back().unwrap();
    let center = image.rgba.as_chunks::<4>().0.get(8 * 16 + 8).unwrap();
    let expected = ((0.56f32 + 0.35) * 255.0).round() as u8;
    assert!(
        center[..3].iter().all(|&channel| channel.abs_diff(expected) <= 1),
        "{center:?}"
    );
    assert_eq!(center[3], 255);
}

#[cfg(feature = "gpu")]
const SCENE_ID: &str = "profile/front/scenes/select.toml";
#[cfg(feature = "gpu")]
const BACKDROP_ID: &str = "profile/front/scenes/backdrop.toml";
#[cfg(feature = "gpu")]
const OPENING_ID: &str = "profile/front/camera/opening.toml";

#[cfg(feature = "gpu")]
fn write(root: &Path, id: &str, text: &str) {
    let path = root.join(id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[cfg(feature = "gpu")]
fn append(root: &Path, id: &str, text: &str) {
    let prefix = fs::read_to_string(root.join(id)).unwrap();
    write(root, id, &format!("{prefix}\n{text}"));
}

#[cfg(feature = "gpu")]
fn fixture(root: &Path) {
    cs_testdata::generate_with_looks(root).unwrap();
    let hero_id = "characters/hero/hero.cschr";
    let mut hero = cs_formats::character::descriptor::parse(&fs::read(root.join(hero_id)).unwrap()).unwrap();
    hero.lod = None;
    write(root, hero_id, &hero.to_toml());
    let looks_id = "looks/1.cschr";
    let mut base = cs_formats::character::descriptor::parse(&fs::read(root.join(looks_id)).unwrap()).unwrap();
    base.plugs.clear();
    write(root, looks_id, &base.to_toml());

    fs::write(root.join("world-inputs/height.f32"), [0u8; 33 * 33 * 4]).unwrap();

    let looks = fs::read_to_string(root.join("profile/looks.toml")).unwrap();
    write(
        root,
        "profile/looks.toml",
        &looks.replace("\"head\"", "\"head\", \"face\", \"hair\""),
    );

    let settings = "
        time_of_day = 12
        terrain_fixed_detail = 10
        texture_filter = 'linear'
        camera = { fov = 0.85, near = 0.1, far = 140 }
        clips = { waiting = 'idle', in_view = 'walk', chosen = 'attack' }
        plug_joints = { right = 2, left = 7, shield = 3 }
        chosen_blend = 0.6
    ";
    write(
        root,
        SCENE_ID,
        &format!(
            "
        zone = 'zones/synthetic.cszone'
        opening = '{OPENING_ID}'
        moves = [{{ from = 0, to = 1, path = '{OPENING_ID}' }}]
        shadow = {{ texture_size = 64, lod_offset = 1, quad_size = 3.0, alpha = 0.8 }}
        {settings}
        {SLOTS}
    "
        ),
    );
    write(
        root,
        BACKDROP_ID,
        &format!("backdrop = 0xFF204080\n{settings}\n{SLOTS}"),
    );
    write(
        root,
        OPENING_ID,
        "
        format = 1
        keys_per_second = 2
        eye = [[15, 5, 19], [15, 5, 19]]
        look_at = [[15, 0, 11], [15, 0, 11]]
    ",
    );
    write(
        root,
        "tables/nations.toml",
        &format!(
            "
        [[row]]
        id = 1
        name = 'front.fixture.nation'
        select_scene = '{SCENE_ID}'
    "
        ),
    );
    write(
        root,
        "tables/classes.toml",
        "
        [[row]]
        id = 1
        name = 'front.fixture.class'
    ",
    );
    write(
        root,
        "tables/races.toml",
        "
        [[row]]
        id = 1
        nation = 1
        name = 'front.fixture.race'
        default_class = 1
        looks = 1
        select_character = 'characters/hero/hero.cschr'
        face_count = 8
        hair_count = 8

        [[row]]
        id = 2
        nation = 1
        name = 'front.fixture.race'
        default_class = 1
        looks = 1
    ",
    );
    write(
        root,
        "strings/en/front.toml",
        "
        front.fixture.nation = 'Fixture nation'
        front.fixture.race = 'Fixture race'
        front.fixture.class = 'Fixture class'
    ",
    );
    append(
        root,
        "tables/equipment_slots.toml",
        "
        [[row]]
        id = 3
        key = 'helmet'
        role = 'body'
        part_slot = 'hair'
        [[row]]
        id = 4
        key = 'robe'
        role = 'body'
        part_slot = 'upper'
        [[row]]
        id = 5
        key = 'left_hand'
        role = 'left_hand'
    ",
    );
    append(
        root,
        "tables/items.toml",
        "
        [[row]]
        id = 3001
        name = 'item.fixture_helmet'
        category = 'armour'
        model = 4
        slots = [3]
        [[row]]
        id = 3002
        name = 'item.fixture_robe'
        category = 'armour'
        model = 5
        slots = [4]
        [[row]]
        id = 3003
        name = 'item.fixture_shield'
        category = 'shield'
        model = 6
        slots = [5]
    ",
    );
    append(
        root,
        "tables/item_looks.toml",
        "
        [[row]]
        id = 4
        model = 4
        part = 'looks/parts/hair00.part.glb'
        [[row]]
        id = 5
        model = 5
        part = 'looks/parts/whole.part.glb'
        hides = ['lower']
        [[row]]
        id = 6
        model = 6
        plug = 'characters/hero/sword.csplug'
    ",
    );
}

#[cfg(feature = "gpu")]
#[test]
fn t_aud_063_select_camera_runs_sound_areas_on_the_host_mixer() {
    use cs_audio::{
        mixer::{Config, Mixer, SAMPLE_RATE, Settings},
        output::NullOutput,
    };
    use cs_pack::audio::{AudioSource, encode_opus};

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fixture(root);
    let frames = SAMPLE_RATE;
    let data_bytes = frames * 2;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data_bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]); // PCM, mono
    wav.extend(SAMPLE_RATE.to_le_bytes());
    wav.extend((SAMPLE_RATE * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]); // block alignment and bits per sample
    wav.extend(b"data");
    wav.extend(data_bytes.to_le_bytes());
    for i in 0..frames {
        wav.extend(if i % 120 < 60 { 4096_i16 } else { -4096 }.to_le_bytes());
    }
    let audio = encode_opus(&wav, &"sound/area.wav".parse().unwrap(), AudioSource::Wav, 32).unwrap();
    fs::create_dir(root.join("sound")).unwrap();
    fs::write(root.join("sound/area.opus"), audio).unwrap();
    append(
        root,
        "zones/synthetic.zone.toml",
        r#"
[[sound_sets]]
loops = [{ sound = "sound/area.opus", interval = 0.5 }, {}, {}, {}]
points = [{ sound = "sound/area.opus", interval = 0.5 }, {}, {}, {}]
music = "sound/area.opus"

[[sound_areas]]
min = [2, 6]
max = [10, 8]
set = 0
"#,
    );

    let resolver =
        Arc::new(cs_pack::load_folder(root, None, &Limits::default(), &supported_formats()).unwrap());
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let registry = Registry::<cs_platform::config::Player>::new(cs_render::settings::config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let render = RenderSettings::from_config(&config).unwrap();
    let options = render.render_options(profile.render);
    let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
    let camera = motion(&format!(
        "zone = 'zones/synthetic.cszone'\nopening = 'opening'\n{MOVES}"
    ));
    let mut scene = SelectScene::load(
        &mut assets,
        camera,
        &[],
        options,
        PixelSize::new(64, 48),
        SelectVideo::default(),
    )
    .unwrap();
    let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
    scene.update_sound_areas(&mut mixer).unwrap();
    assert_eq!(mixer.voice_counts().0, 0, "outside the area");
    scene.advance(Duration::ZERO).unwrap();
    scene.advance(Duration::from_millis(500)).unwrap();
    scene.update_sound_areas(&mut mixer).unwrap();
    NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE) / 2);
    scene.update_sound_areas(&mut mixer).unwrap();
    assert_eq!(mixer.voice_counts().0, 3, "point, loop and music inside the area");

    scene.advance(Duration::from_secs(2)).unwrap();
    for _ in 0..4 {
        scene.update_sound_areas(&mut mixer).unwrap();
        NullOutput.advance(&mut mixer, u64::from(SAMPLE_RATE));
    }
    assert_eq!(
        mixer.voice_counts().0,
        0,
        "the area fades out when the camera leaves"
    );

    let camera = motion("zone = 'zones/synthetic.cszone'\nopening = 'opening'");
    scene.advance_with_camera(&camera, Duration::ZERO).unwrap();
    scene.advance(Duration::from_millis(500)).unwrap();
    scene.advance(Duration::from_millis(500)).unwrap();
    scene.update_sound_areas(&mut mixer).unwrap();
    scene.update_sound_areas(&mut mixer).unwrap();
    assert!(mixer.voice_counts().0 > 0);
    scene.stop_sound_areas(&mut mixer);
    assert_eq!(
        mixer.voice_counts().0,
        0,
        "leaving character select releases the area"
    );
}

// T-GST-10 model/clip half and T-ENT-17 select-scene images via the production entry point.
#[cfg(feature = "gpu")]
#[test]
fn t_gst_088_only_in_view_slot_characters_cast_shadows() {
    let folder = tempfile::tempdir().unwrap();
    fixture(folder.path());
    let resolver =
        cs_pack::load_folder(folder.path(), None, &Limits::default(), &supported_formats()).unwrap();
    // Test the actual resolver's profile and effective table paths just as a client would.
    assert!(resolver.get(&SCENE_ID.parse().unwrap()).is_some());
    let resolver = Arc::new(resolver);
    let profile = RuntimeProfile::load(
        &resolver,
        &[
            "entities.shadow.scale=1".into(),
            "entities.shadow.elevation=[0.75,0.75]".into(),
            "entities.shadow.lift=0.25".into(),
        ],
    )
    .unwrap();
    let descriptor = SelectDescriptor::for_nation(&profile.profile, 1)
        .unwrap()
        .unwrap();
    let camera = SelectCamera::new(descriptor, &profile.profile).unwrap();
    let registry = Registry::<cs_platform::config::Player>::new(cs_render::settings::config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let render = RenderSettings::from_config(&config).unwrap();
    let options = render.render_options(profile.render);
    let size = PixelSize::new(192, 144);
    let gpu = GpuDevice::headless().unwrap();
    let mut output = OffscreenTarget::with_device(&gpu, size, options).unwrap();
    let mut assets = Assets::new(gpu, resolver, profile, &render).unwrap();
    let slot = |slot, race, equipment, created| SlotSummary {
        slot,
        race,
        class: 1,
        appearance: &[7, 7],
        equipment,
        created,
    };
    let equipment = [(0, 1001), (3, 3001), (4, 3002), (5, 3003)];
    let summaries = [
        slot(1, 1, &equipment, false),
        slot(0, 1, &[], false),
        slot(2, 2, &[], false),
    ];
    let dark = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    let mut scene = SelectScene::load(&mut assets, camera, &summaries, options, size, dark).unwrap();
    assert!(scene.character(2).is_none());
    let part = |slot, key| {
        scene
            .character(slot)
            .unwrap()
            .part_slots()
            .find(|(name, _)| *name == key)
            .and_then(|(_, id)| id)
            .map(|id| id.as_str())
    };
    assert_eq!(part(0, "face"), Some("looks/parts/face07.part.glb"));
    assert_eq!(part(0, "hair"), Some("looks/parts/hair07.part.glb"));
    assert_eq!(part(0, "lower"), Some("characters/hero/lower.part.glb"));
    assert_eq!(part(1, "hair"), Some("looks/parts/hair00.part.glb"));
    assert_eq!(part(1, "upper"), Some("looks/parts/whole.part.glb"));
    assert_eq!(part(1, "lower"), None);
    assert!(
        !scene
            .character(0)
            .unwrap()
            .plug_slots()
            .any(|(_, plug)| plug.is_some())
    );
    let armed = scene.character(1).unwrap();
    assert!(
        armed
            .plug_slots()
            .any(|(slot, plug)| slot == "right" && plug.is_some())
    );
    assert!(
        armed
            .plug_slots()
            .any(|(slot, plug)| slot == "left" && plug.is_some())
    );
    assert_eq!(armed.scene_plug_joint("right"), Some(2));
    assert_eq!(armed.scene_plug_joint("left"), Some(3));

    fn clip(scene: &SelectScene, slot: u8) -> &str {
        let model = scene.character(slot).unwrap();
        &model.clips().get(model.main()).unwrap().name
    }
    assert_eq!((clip(&scene, 0), clip(&scene, 1)), ("idle", "idle"));
    assert!(scene.finish_path());
    scene.advance(Duration::ZERO).unwrap();
    assert_eq!((clip(&scene, 0), clip(&scene, 1)), ("walk", "idle"));

    let mut draw = |scene: &mut SelectScene, assets: &Assets, video| {
        let frame = scene.prepare(size, assets, Duration::ZERO, video).unwrap();
        output
            .render(cs_render::Color::BLACK, |pass| frame.present(pass))
            .unwrap();
        output.read_back().unwrap().rgba
    };
    let shadows = SelectVideo {
        shadows: true,
        ..dark
    };
    let baseline = draw(&mut scene, &assets, dark);
    let first_shadow = draw(&mut scene, &assets, shadows);
    assert!(first_shadow != baseline, "slot 0 should cast a visible shadow");

    assert!(scene.move_to(1));
    scene.advance(Duration::ZERO).unwrap();
    assert_eq!((clip(&scene, 0), clip(&scene, 1)), ("idle", "idle"));
    assert!(scene.finish_path());
    scene.advance(Duration::ZERO).unwrap();
    assert_eq!((clip(&scene, 0), clip(&scene, 1)), ("idle", "walk"));
    let second_base = draw(&mut scene, &assets, dark);
    let second_shadow = draw(&mut scene, &assets, shadows);
    assert!(
        second_shadow != second_base,
        "slot 1 should cast a visible shadow"
    );
    let differences = |base: &[u8], with_shadow: &[u8]| {
        base.as_chunks::<4>()
            .0
            .iter()
            .zip(with_shadow.as_chunks::<4>().0)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let first = differences(&baseline, &first_shadow);
    let second = differences(&second_base, &second_shadow);
    assert!(
        first.difference(&second).next().is_some(),
        "first slot should have its own shadow pixels"
    );
    assert!(
        second.difference(&first).next().is_some(),
        "second slot should have its own shadow pixels"
    );

    assert!(scene.move_to(2));
    scene.advance(Duration::ZERO).unwrap();
    assert!(
        draw(&mut scene, &assets, shadows) == draw(&mut scene, &assets, dark),
        "empty slot should cast no shadow"
    );

    let empty = draw(&mut scene, &assets, dark);
    let (_, mut previews) =
        super::slots::load(&mut assets, scene.camera(), &[slot(2, 1, &[], false)]).unwrap();
    let preview = previews.pop().unwrap();
    scene.set_create_preview(&mut assets, Some(preview)).unwrap();
    let preview_pixels = draw(&mut scene, &assets, dark);
    assert!(preview_pixels != empty, "the create preview must be visible");
    assert!(
        draw(&mut scene, &assets, shadows) == preview_pixels,
        "the create preview must cast no shadow"
    );
    scene.set_create_preview(&mut assets, None).unwrap();
    assert!(scene.move_to(1));
    assert!(scene.choose());
    scene.advance(Duration::from_millis(300)).unwrap();
    assert_eq!(clip(&scene, 1), "attack");
    assert_eq!(scene.character(1).unwrap().frame(), 60.0);
    scene.advance(Duration::from_millis(300)).unwrap();
    assert_eq!(scene.character(1).unwrap().frame(), 60.0);
    for _ in 0..60 {
        scene.advance(Duration::from_secs_f64(1.0 / 30.0)).unwrap();
    }
    assert!(scene.chosen_clip_ended());
    assert_eq!(scene.character(1).unwrap().frame(), 90.0);
    scene.advance(Duration::from_secs(2)).unwrap();
    assert_eq!(scene.character(1).unwrap().frame(), 90.0);

    let backdrop = SelectDescriptor::load(&assets.profile.profile, BACKDROP_ID).unwrap();
    let camera = SelectCamera::new(backdrop, &assets.profile.profile).unwrap();
    let created = [slot(1, 1, &[], true)];
    let mut scene = SelectScene::load(&mut assets, camera, &created, options, size, dark).unwrap();
    assert_eq!(clip(&scene, 1), "walk");
    let frame = scene.prepare(size, &assets, Duration::ZERO, dark).unwrap();
    output
        .render(cs_render::Color::BLACK, |pass| frame.present(pass))
        .unwrap();
    let image = output.read_back().unwrap();
    assert!(image.rgba.as_chunks::<4>().0.contains(&[32, 64, 128, 255]));
}

/// The capture assets' board bundle, whose mesh part draws [`BOARDS_MESH`].
#[cfg(feature = "gpu")]
const BOARDS: &str = "fx/boards.cseffect";
#[cfg(feature = "gpu")]
const BOARDS_MESH: &str = "meshes/shape_banner.glb";

/// The slot fixture with item 1002, a blade whose weapon glow (effect row 2, with `row` added to it) shows
/// [`BOARDS`].
#[cfg(feature = "gpu")]
fn weapon_glow_assets(row: &str) -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
    armed_assets(|root| {
        write(
            root,
            "fx/blade.csglow",
            &format!("effect = '{BOARDS}'\njitter_steps = 1\n"),
        );
        append(
            root,
            "tables/effects.toml",
            &format!("[[row]]\nid = 2\neffect = 'fx/blade.csglow'\n{row}"),
        );
        "glow_effect = 2".into()
    })
}

/// The slot fixture with [`BOARDS`] and item 1002, a blade with the item columns `setup` writes its assets for and
/// returns.
#[cfg(feature = "gpu")]
fn armed_assets(
    setup: impl FnOnce(&Path) -> String,
) -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fixture(root);
    let effects = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_capture_assets(effects.path()).unwrap();
    fs::create_dir_all(root.join("fx")).unwrap();
    fs::copy(effects.path().join(BOARDS), root.join(BOARDS)).unwrap();
    let columns = setup(root);
    let items = fs::read_to_string(root.join("tables/items.toml")).unwrap();
    let blade = items.split("[[row]]").nth(1).unwrap();
    append(
        root,
        "tables/items.toml",
        &format!("[[row]]{}\n{columns}\n", blade.replace("id = 1001", "id = 1002")),
    );
    let resolver =
        Arc::new(cs_pack::load_folder(root, None, &Limits::default(), &supported_formats()).unwrap());
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let registry = Registry::<cs_platform::config::Player>::new(cs_render::settings::config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let render = RenderSettings::from_config(&config).unwrap();
    let options = render.render_options(profile.render);
    let gpu = GpuDevice::headless().unwrap();
    (
        folder,
        Assets::new(gpu, resolver, profile, &render).unwrap(),
        options,
    )
}

/// The select scene with one created slot wearing `equipment`.
#[cfg(feature = "gpu")]
fn armed_scene(
    assets: &mut Assets,
    options: cs_render::RenderOptions,
    size: PixelSize,
    video: SelectVideo,
    equipment: &[(u8, u32)],
) -> SelectScene {
    let backdrop = SelectDescriptor::load(&assets.profile.profile, BACKDROP_ID).unwrap();
    let camera = SelectCamera::new(backdrop, &assets.profile.profile).unwrap();
    let summary = SlotSummary {
        slot: 1,
        race: 1,
        class: 1,
        appearance: &[0, 0],
        equipment,
        created: true,
    };
    SelectScene::load(assets, camera, &[summary], options, size, video).unwrap()
}

// GST-120: a create preview placed after the scene was loaded gets its weapon glow loaded into the scene's effects.
#[cfg(feature = "gpu")]
#[test]
fn t_gst_120_create_preview_with_weapon_glow_loads_its_effects() {
    let (_folder, mut assets, options) = weapon_glow_assets("");
    let size = PixelSize::new(96, 72);
    let video = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    let scene =
        |assets: &mut Assets, equipment: &[(u8, u32)]| armed_scene(assets, options, size, video, equipment);
    let mut armed = scene(&mut assets, &[(0, 1002)]);
    assert!(armed.prepare(size, &assets, Duration::ZERO, video).is_ok());
    let preview = armed.objects.remove(0);
    let mut select = scene(&mut assets, &[]);
    select.set_create_preview(&mut assets, Some(preview)).unwrap();
    assert!(select.create_preview_mut().is_some());
    if let Err(error) = select.prepare(size, &assets, Duration::ZERO, video) {
        panic!("{error}");
    }
    select.set_create_preview(&mut assets, None).unwrap();
    assert!(select.create_preview_mut().is_none());
}

/// ENG-067 (FXR-100, Q-1641) for a character's effects: in a hosted world scene a weapon glow whose effect row has
/// no `preload` loads on the pool, and the character attaches it once the glow, the bundle it shows and that
/// bundle's mesh are ready. Before, `add_characters` read and parsed them on the frame thread; with the glow's load
/// still running the attachment now waits instead of failing.
#[cfg(feature = "gpu")]
#[test]
fn eng_067_a_hosted_scene_attaches_a_weapon_glow_once_its_assets_are_ready() {
    use std::sync::RwLock;

    use cs_pack_core::AssetKind;
    use cs_render::MeshLoadState;

    use crate::{
        assets::read_kind,
        scene::{Preview, WorldEntry, WorldScene, camera::Camera, zones_for_release},
        tasks::{PoolConfig, TaskPool},
    };

    const MESH: &str = "meshes/shape_banner.glb";

    let (_folder, mut assets, options) = weapon_glow_assets("preload = false\n");
    let size = PixelSize::new(96, 72);
    let video = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    let mut armed = armed_scene(&mut assets, options, size, video, &[(0, 1002)]);
    let mut preview = armed.objects.remove(0);
    drop(armed);

    let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
    assets.tasks = Some(pool.sender());
    let zones = zones_for_release(&assets.resolver, &assets.profile)
        .unwrap()
        .unwrap();
    let mut world = None;
    WorldScene::enter(
        &mut world,
        &zones,
        1,
        &mut assets,
        &mut Camera::default(),
        WorldEntry {
            options,
            size,
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )
    .unwrap();
    let mut world = world.unwrap();
    world.use_host_pool();
    // The bundle's mesh reads only once the gate opens.
    let gate = Arc::new(RwLock::new(()));
    let held = gate.write().unwrap();
    let (source, mesh_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
    assets.meshes = cs_render::MeshCache::with_colour_pipeline(
        assets.gpu.clone(),
        assets.meshes.config(),
        assets.profile.render.color_pipeline,
        move |id| {
            if id.as_str() == MESH {
                drop(mesh_gate.read());
            }
            read_kind(&source, id, AssetKind::Mesh).map_err(|error| error.to_string())
        },
    )
    .unwrap();

    let effects = world.effects_mut();
    assets
        .with_streamed_loads(|assets| effects.add_characters(assets, std::slice::from_ref(&preview)))
        .unwrap();
    let Preview::Character(character) = &mut preview.preview else {
        panic!("the slot is a character");
    };
    // The glow is loading: nothing attaches and nothing fails.
    character.attach_world_effect(effects).unwrap();
    assert!(!character.has_attached_glow());
    // The glow arrives and names its bundle, which loads next; the bundle's mesh stays behind the gate.
    effects.wait_for_loads(&mut assets);
    effects.wait_for_loads(&mut assets);
    let mesh = assets.request_mesh(MESH.parse().unwrap()).unwrap();
    assets.upload_pending().unwrap();
    assert_eq!(mesh.state(), MeshLoadState::Loading);
    character.attach_world_effect(effects).unwrap();
    assert!(
        !character.has_attached_glow(),
        "attached before its mesh was resident"
    );

    drop(held);
    assets.meshes.finish(&mesh, crate::assets::LOAD_TIMEOUT).unwrap();
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    character.attach_world_effect(effects).unwrap();
    assert!(character.has_attached_glow());
    drop(pool);
}

/// The effect plug item 1002 wears: one entry showing [`BOARDS`] on joint 0.
#[cfg(feature = "gpu")]
const EFFECT_PLUG: &str = "fx/aura.csfxplug";

/// The slot fixture with item 1002, a blade whose effect plug [`EFFECT_PLUG`] shows [`BOARDS`].
#[cfg(feature = "gpu")]
fn effect_plug_assets() -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
    armed_assets(|root| {
        write(
            root,
            EFFECT_PLUG,
            &format!("[[entry]]\neffect = '{BOARDS}'\njoint = 0\n"),
        );
        format!("effect_plug = '{EFFECT_PLUG}'")
    })
}

/// The created slot character of `assets` wearing item 1002.
#[cfg(feature = "gpu")]
fn armed_preview(assets: &mut Assets, options: cs_render::RenderOptions) -> crate::scene::Object {
    let size = PixelSize::new(96, 72);
    let video = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    armed_scene(assets, options, size, video, &[(0, 1002)])
        .objects
        .remove(0)
}

/// Zone 1 of the fixture, its effects able to load on `pool` once hosted (ENG-067).
#[cfg(feature = "gpu")]
fn pooled_world(
    assets: &mut Assets,
    pool: &crate::tasks::TaskPool,
    options: cs_render::RenderOptions,
) -> crate::scene::WorldScene {
    use crate::scene::{WorldEntry, WorldScene, camera::Camera, zones_for_release};

    assets.tasks = Some(pool.sender());
    let zones = zones_for_release(&assets.resolver, &assets.profile)
        .unwrap()
        .unwrap();
    let mut world = None;
    WorldScene::enter(
        &mut world,
        &zones,
        1,
        assets,
        &mut Camera::default(),
        WorldEntry {
            options,
            size: PixelSize::new(96, 72),
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )
    .unwrap();
    world.unwrap()
}

/// Makes `assets` read the mesh `id` only while nobody holds the returned lock for writing.
#[cfg(feature = "gpu")]
fn gate_mesh(assets: &mut Assets, id: &'static str) -> Arc<std::sync::RwLock<()>> {
    use cs_pack_core::AssetKind;

    let gate = Arc::new(std::sync::RwLock::new(()));
    let (source, mesh_gate) = (Arc::clone(&assets.resolver), Arc::clone(&gate));
    assets.meshes = cs_render::MeshCache::with_colour_pipeline(
        assets.gpu.clone(),
        assets.meshes.config(),
        assets.profile.render.color_pipeline,
        move |mesh| {
            if mesh.as_str() == id {
                drop(mesh_gate.read());
            }
            crate::assets::read_kind(&source, mesh, AssetKind::Mesh).map_err(|error| error.to_string())
        },
    )
    .unwrap();
    gate
}

#[cfg(feature = "gpu")]
fn character(object: &mut crate::scene::Object) -> &mut crate::scene::Character {
    match &mut object.preview {
        crate::scene::Preview::Character(character) => character,
        crate::scene::Preview::Geometry(_) => panic!("the slot is a character"),
    }
}

/// ENG-067 (FXR-100) for a character's effect plug: in a hosted world scene the plug a worn item names is read and
/// parsed on the pool, and the character attaches it only once the plug and the bundle it shows are loaded, with
/// that bundle's mesh resident. While the plug's load runs the attachment waits instead of failing.
#[cfg(feature = "gpu")]
#[test]
fn eng_067_a_hosted_scene_attaches_an_effect_plug_once_its_assets_are_ready() {
    use crate::tasks::{PoolConfig, TaskPool};

    let (_folder, mut assets, options) = effect_plug_assets();
    let mut preview = armed_preview(&mut assets, options);
    let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
    let mut world = pooled_world(&mut assets, &pool, options);
    world.use_host_pool();

    let effects = world.effects_mut();
    assets
        .with_streamed_loads(|assets| effects.add_characters(assets, std::slice::from_ref(&preview)))
        .unwrap();
    let character = character(&mut preview);
    // The plug is loading: nothing attaches and nothing fails.
    character.attach_world_effect(effects).unwrap();
    assert!(character.effect_plug_clocks().is_empty());

    effects.wait_for_loads(&mut assets);
    effects.wait_for_loads(&mut assets);
    let mesh = assets.request_mesh(BOARDS_MESH.parse().unwrap()).unwrap();
    assets.meshes.finish(&mesh, crate::assets::LOAD_TIMEOUT).unwrap();
    character.attach_world_effect(effects).unwrap();
    assert_eq!(character.effect_plug_clocks(), [0.0]);

    let caller = std::thread::current().name().unwrap_or_default().to_owned();
    let reads = effects.library_read_threads();
    let readers: Vec<_> = reads
        .iter()
        .filter(|(id, _)| id == EFFECT_PLUG)
        .map(|(_, thread)| thread.as_str())
        .collect();
    assert_eq!(readers.len(), 1, "{reads:?}");
    assert!(
        readers[0].starts_with("cs-worker-") && readers[0] != caller,
        "{reads:?}"
    );
    assert!(effects.load_errors().is_empty());
    drop(pool);
}

/// ENG-067 (Q-1641) for the effect an effect plug shows: once the plug is loaded, its bundle loads on the pool and
/// the effect starts, with its clock at 0, only once the bundle's mesh is resident; while the mesh loads the
/// character attaches nothing.
#[cfg(feature = "gpu")]
#[test]
fn eng_067_a_plug_effect_starts_once_its_meshes_are_resident() {
    use cs_render::MeshLoadState;

    use crate::tasks::{PoolConfig, TaskPool};

    let (_folder, mut assets, options) = effect_plug_assets();
    let mut preview = armed_preview(&mut assets, options);
    let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
    let mut world = pooled_world(&mut assets, &pool, options);
    world.use_host_pool();
    let gate = gate_mesh(&mut assets, BOARDS_MESH);
    let held = gate.write().unwrap();

    let effects = world.effects_mut();
    assets
        .with_streamed_loads(|assets| effects.add_characters(assets, std::slice::from_ref(&preview)))
        .unwrap();
    let character = character(&mut preview);
    // The plug arrives and names its bundle, which loads next; the bundle's mesh stays behind the gate.
    effects.wait_for_loads(&mut assets);
    effects.wait_for_loads(&mut assets);
    assert!(
        effects.library_reads().iter().any(|id| id == BOARDS),
        "the plug's bundle was never read"
    );
    let mesh = assets.request_mesh(BOARDS_MESH.parse().unwrap()).unwrap();
    assets.upload_pending().unwrap();
    assert_eq!(mesh.state(), MeshLoadState::Loading);
    character.attach_world_effect(effects).unwrap();
    assert!(
        character.effect_plug_clocks().is_empty(),
        "the plug's effect started before its mesh was resident"
    );

    drop(held);
    assets.meshes.finish(&mesh, crate::assets::LOAD_TIMEOUT).unwrap();
    assert_eq!(mesh.state(), MeshLoadState::Ready);
    character.attach_world_effect(effects).unwrap();
    assert_eq!(character.effect_plug_clocks(), [0.0]);
    drop(pool);
}

/// `resolver` with `id` declared as a character plug instead of its own kind, as a package whose manifest names
/// the asset wrongly would.
#[cfg(feature = "gpu")]
fn redeclared_as_plug(resolver: &cs_pack_core::Resolver, id: &str) -> cs_pack_core::Resolver {
    use cs_pack_core::{AssetKind, PackageAsset, PackageBuilder, Resolver, Role};

    let limits = Limits::default();
    let package = resolver.get(&id.parse().unwrap()).unwrap().package().clone();
    let assets: Vec<_> = resolver
        .assets_for(Role::Both)
        .map(|asset| (asset.entry().clone(), resolver.read(&asset.entry().id).unwrap()))
        .collect();
    let mut builder = PackageBuilder::in_memory(&limits, package.name.clone(), package.version.clone());
    for (entry, bytes) in &assets {
        let (kind, format) = if entry.id.as_str() == id {
            (AssetKind::Plug, cs_formats::character::plug::FORMAT_VERSION)
        } else {
            (entry.kind, entry.format)
        };
        builder
            .add_asset_with_licence(
                PackageAsset {
                    id: entry.id.clone(),
                    kind,
                    format,
                    role: entry.role,
                    bytes,
                    already_compressed: false,
                },
                entry.licence.clone(),
            )
            .unwrap();
    }
    let (manifest, hash) = builder.build_manifest().unwrap();
    let bytes = assets
        .into_iter()
        .map(|(entry, bytes)| (entry.id, bytes))
        .collect();
    Resolver::from_memory(manifest, hash, bytes, &supported_formats()).unwrap()
}

/// ENG-056 (ENG-055 `kind`, ENG-067): an effect plug, or the bundle it shows, whose package declares it of another
/// kind fails on the pool as it does when read on the frame thread, with the same error and before its bytes are
/// read, so it never parses as an effect asset. The character attaches none of its effect plugs, the failure is
/// reported once, and a failed plug's bundle is never loaded.
#[cfg(feature = "gpu")]
#[test]
fn eng_056_a_wrong_kind_effect_plug_fails_on_the_pool_as_on_the_frame_thread() {
    use crate::tasks::{PoolConfig, TaskPool};

    for wrong in [EFFECT_PLUG, BOARDS] {
        let (_folder, mut assets, options) = effect_plug_assets();
        let mut preview = armed_preview(&mut assets, options);
        assets.resolver = Arc::new(redeclared_as_plug(&assets.resolver, wrong));
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let mut world = pooled_world(&mut assets, &pool, options);

        // Not hosted: the plug and its bundle are read when the character is added, and the read fails.
        let synchronous = world
            .effects_mut()
            .add_characters(&mut assets, std::slice::from_ref(&preview))
            .unwrap_err()
            .to_string();
        assert_eq!(synchronous, format!("{wrong} is plug, expected effect"));

        world.use_host_pool();
        let effects = world.effects_mut();
        assets
            .with_streamed_loads(|assets| effects.add_characters(assets, std::slice::from_ref(&preview)))
            .unwrap();
        let character = character(&mut preview);
        // The pool can finish the failing read before `add_characters` last polls it, and the first attachment then
        // reports the failure; otherwise that attachment waits for the read and the one after the loads reports it.
        let mut failed = vec![character.attach_world_effect(effects).is_err()];
        effects.wait_for_loads(&mut assets);
        assert_eq!(effects.load_errors(), [(wrong.to_owned(), synchronous)]);
        failed.push(character.attach_world_effect(effects).is_err());
        assert_eq!(
            failed.iter().filter(|failed| **failed).count(),
            1,
            "{wrong}: {failed:?}"
        );
        assert!(character.effect_plug_clocks().is_empty(), "{wrong}");
        // Reported once: the next frame's settle step does not try again.
        character.attach_world_effect(effects).unwrap();
        let reads = effects.library_reads();
        assert!(!reads.iter().any(|id| id == wrong), "{reads:?}");
        if wrong == EFFECT_PLUG {
            assert!(!reads.iter().any(|id| id == BOARDS), "{reads:?}");
        }
        drop(pool);
    }
}

// ZON-094: the character-selection scene loads its zone row without the row's `preload` list,
// which a world entry of the same row loads and holds. (It posts no arrival notice either: the
// select screen has no HUD, which is where the notice lives.)
#[cfg(feature = "gpu")]
#[test]
fn zon_094_select_scene_loads_the_zone_row_without_its_preloads() {
    use cs_formats::texture::{
        ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };

    use crate::scene::{WorldEntry, WorldScene, camera::Camera, zones_for_release};

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fixture(root);
    // A texture nothing but the select zone's row names, in its preload list.
    let preload_id = "textures/zon094_preload.ktx2";
    let pixels = [40u8, 80, 120, 255].repeat(16);
    let texture = cs_formats::texture::write(&WriteTexture {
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
    .unwrap();
    fs::create_dir_all(root.join("textures")).unwrap();
    fs::write(root.join(preload_id), texture).unwrap();
    let zones_path = root.join("tables/zones.toml");
    let zones = fs::read_to_string(&zones_path).unwrap();
    let first_row = "server = \"zones/synthetic.cszsrv\"\n";
    assert!(zones.contains(first_row));
    fs::write(
        &zones_path,
        zones.replacen(
            first_row,
            &format!("{first_row}preload = [\"{preload_id}\"]\n"),
            1,
        ),
    )
    .unwrap();

    let resolver =
        Arc::new(cs_pack::load_folder(root, None, &Limits::default(), &supported_formats()).unwrap());
    let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
    let registry = Registry::<cs_platform::config::Player>::new(cs_render::settings::config_keys()).unwrap();
    let config = registry
        .load_with_env(Default::default(), &Default::default(), &[])
        .unwrap();
    let render = RenderSettings::from_config(&config).unwrap();
    let options = render.render_options(profile.render);
    let size = PixelSize::new(64, 48);
    let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
    let id = preload_id.parse().unwrap();

    let camera = motion("zone = 'zones/synthetic.cszone'\nopening = 'opening'");
    let select = SelectScene::load(&mut assets, camera, &[], options, size, SelectVideo::default()).unwrap();
    let super::render::Background::Zone(world) = &select.background else {
        panic!("the select scene stages its zone");
    };
    assert_eq!(world.id(), 1);
    assert!(
        !assets.textures.is_cached(&id),
        "the select scene loaded the row's preload"
    );

    // The same row entered as the world loads and holds its preloads (ZON-091).
    let zones = zones_for_release(&assets.resolver, &assets.profile)
        .unwrap()
        .unwrap();
    let mut entered = None;
    WorldScene::enter(
        &mut entered,
        &zones,
        1,
        &mut assets,
        &mut Camera::default(),
        WorldEntry {
            options,
            size,
            preserve_camera: false,
            capture: None,
            objects: &[],
        },
    )
    .unwrap();
    assert!(assets.textures.is_cached(&id));
    drop(select);
}

/// An effect bundle of one particle part whose emitter emits one long-lived particle each time it is advanced, even
/// by no time (an emit interval of 0).
#[cfg(feature = "gpu")]
const EMITTER: &str = "fx/emitter.cseffect";
/// The effects-table row showing [`EMITTER`].
#[cfg(feature = "gpu")]
const EMITTER_ROW: u32 = 9;
/// The effect plug item 1002 wears: one entry showing [`EMITTER`] on joint 0.
#[cfg(feature = "gpu")]
const EMITTER_PLUG: &str = "fx/emitter.csfxplug";

/// An item worn on the back that shows the fixture's cloth cloak.
#[cfg(feature = "gpu")]
const CLOTH_CLOAK: u32 = 2003;

/// The slot fixture with item 1002, a blade whose effect plug [`EMITTER_PLUG`] shows [`EMITTER`], also effect row
/// [`EMITTER_ROW`], and item [`CLOTH_CLOAK`].
#[cfg(feature = "gpu")]
fn emitter_assets() -> (tempfile::TempDir, Assets, cs_render::RenderOptions) {
    use cs_formats::{
        effect::{self, Effect, EffectPart, EmitKind, PartCommon, PartKind, ParticlePart},
        mesh::BlendFactor,
    };

    armed_assets(|root| {
        let part = EffectPart {
            common: PartCommon {
                state: 0b0001_0010,
                src_factor: BlendFactor::SrcAlpha,
                dst_factor: BlendFactor::InvSrcAlpha,
                start_time: 0.0,
                life: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                hide_time: 0.0,
                show_time: 0.0,
                offset: [0.0; 3],
                velocity: [0.0; 3],
                acceleration: [0.0; 3],
                spin: [0.0; 3],
                frame_rate: 0.0,
                frame_flags: 0,
                frames: Vec::new(),
            },
            kind: PartKind::Particle(ParticlePart {
                max_particles: 64,
                burst: 1,
                emit_kind: EmitKind::Spread,
                flags: 0,
                size_min: 0.5,
                size_max: 0.5,
                life_min: 100.0,
                life_max: 100.0,
                box_min: [0.0; 3],
                box_max: [0.0; 3],
                emit_interval: 0.0,
                spread: 0.0,
                gather_point: [0.0; 3],
                emit_direction: [0.0, 0.0, 1.0],
                speed: 0.0,
                particle_spin: 0.0,
                gravity: 0.0,
                texture_spin: 0.0,
                grow: [0.0; 2],
                keys: Vec::new(),
                emitter_shape: None,
                emitter_rate: 0.0,
            }),
        };
        let bytes = effect::write(&Effect {
            life: 0.0,
            speed: 0.0,
            shake_delay: 0.0,
            forward: -1,
            flags: 0,
            parts: vec![part],
        })
        .unwrap();
        fs::write(root.join(EMITTER), bytes).unwrap();
        append(
            root,
            "tables/effects.toml",
            &format!("[[row]]\nid = {EMITTER_ROW}\neffect = '{EMITTER}'\n"),
        );
        write(
            root,
            EMITTER_PLUG,
            &format!("[[entry]]\neffect = '{EMITTER}'\njoint = 0\n"),
        );
        append(
            root,
            "tables/items.toml",
            &format!(
                "[[row]]\nid = {CLOTH_CLOAK}\nname = 'item.cloth_mantle'\ncategory = 'armour'\nmodel = 3\nslots = [1]\n"
            ),
        );
        format!("effect_plug = '{EMITTER_PLUG}'")
    })
}

/// What a frame of the selection scene advances: the zone's progress and its point effect's state (with a zone),
/// and the slot character's attached effect clocks and random draws and its cloaks.
#[cfg(feature = "gpu")]
#[derive(Debug, Clone, PartialEq)]
struct SelectProgress {
    zone: Option<(f64, u64)>,
    point: Option<crate::scene::EffectState>,
    plug_clocks: Vec<f32>,
    plug_draws: Vec<u64>,
    cloaks: Vec<Vec<[f32; 3]>>,
}

#[cfg(feature = "gpu")]
fn select_progress(scene: &mut SelectScene, point: Option<u64>) -> SelectProgress {
    let (zone, point) = match &mut scene.background {
        super::render::Background::Zone(world) => (
            Some(world.zone_progress()),
            point.and_then(|serial| {
                world
                    .effects_mut()
                    .point_effect_states()
                    .into_iter()
                    .find(|state| state.serial == serial)
            }),
        ),
        super::render::Background::Backdrop(_) => (None, None),
    };
    let character = scene.character(0).unwrap();
    SelectProgress {
        zone,
        point,
        plug_clocks: character.effect_plug_clocks(),
        plug_draws: character.effect_plug_random_draws(),
        cloaks: [0, 1]
            .into_iter()
            .flat_map(|slot| scene.character(slot).unwrap().cloak_positions())
            .collect(),
    }
}

// ENG-012 (Q-1655), ANI-050: the character-selection scene's F6 step is its update. Once per frame, by the frame's
// step, it advances the zone, the zone's effects, the characters' attached effects and their cloaks; the draw (F9)
// advances none of them, also before the first update. So an interval-0 emitter, in the zone or worn by a character,
// emits once a frame, not again in the draw. For the zone scene and the flat backdrop.
#[cfg(feature = "gpu")]
#[test]
fn eng_012_the_select_scene_advances_once_per_frame_in_its_update_and_its_draw_only_draws() {
    const STEP: Duration = Duration::from_millis(50);
    let (_folder, mut assets, options) = emitter_assets();
    let size = PixelSize::new(96, 72);
    let video = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    for id in [SCENE_ID, BACKDROP_ID] {
        let descriptor = SelectDescriptor::load(&assets.profile.profile, id).unwrap();
        let camera = SelectCamera::new(descriptor, &assets.profile.profile).unwrap();
        let summary = |slot, equipment| SlotSummary {
            slot,
            race: 1,
            class: 1,
            appearance: &[0, 0],
            equipment,
            created: false,
        };
        // Slot 0 wears the blade with the emitter and the simple cloak, slot 1 the cloth cloak.
        let summaries = [
            summary(0, &[(0, 1002), (1, 2001)]),
            summary(1, &[(1, CLOTH_CLOAK)]),
        ];
        let mut scene =
            SelectScene::load(&mut assets, camera.clone(), &summaries, options, size, video).unwrap();
        let point = match &mut scene.background {
            super::render::Background::Zone(world) => {
                let effects = world.effects_mut();
                let asset = effects
                    .load_point_effect(&mut assets, EMITTER_ROW)
                    .unwrap()
                    .unwrap();
                Some(
                    effects
                        .place_point_effect(&asset, Vec3::new(13.0, 0.0, 11.0))
                        .unwrap(),
                )
            }
            super::render::Background::Backdrop(_) => None,
        };
        let initial = select_progress(&mut scene, point);
        assert_eq!(initial.cloaks.len(), 2, "{id}: the characters wear a cloak each");
        drop(scene.prepare(size, &assets, STEP, video).unwrap());
        assert_eq!(
            select_progress(&mut scene, point),
            initial,
            "{id}: a draw before the first update advanced the scene"
        );
        let step = STEP.as_secs_f32();
        for frame in 1..=3 {
            let before = select_progress(&mut scene, point);
            scene.advance_with_camera(&camera, STEP).unwrap();
            scene.update(size, &assets, STEP, video).unwrap();
            let updated = select_progress(&mut scene, point);
            if let (Some(before), Some(updated)) = (before.zone, updated.zone) {
                assert!(
                    (updated.0 - before.0 - STEP.as_secs_f64()).abs() < 1e-9,
                    "{id} frame {frame}: the update advanced the zone by {}",
                    updated.0 - before.0
                );
            }
            if point.is_some() {
                let (before, updated) = (before.point.unwrap(), updated.point.unwrap());
                assert!(
                    (updated.clock - before.clock - step).abs() < 1e-5,
                    "{id} frame {frame}: the update advanced the zone's effect by {}",
                    updated.clock - before.clock
                );
                assert!(
                    updated.random_draws > before.random_draws,
                    "{id} frame {frame}: the zone's effect did not emit"
                );
            }
            assert_eq!(
                updated.plug_clocks.len(),
                1,
                "{id} frame {frame}: the character wears the emitter"
            );
            let advanced = updated.plug_clocks[0] - before.plug_clocks.first().copied().unwrap_or(0.0);
            assert!(
                (advanced - step).abs() < 1e-5,
                "{id} frame {frame}: the update advanced the worn effect by {advanced}"
            );
            assert!(
                updated.plug_draws[0] > before.plug_draws.first().copied().unwrap_or(0),
                "{id} frame {frame}: the worn effect did not emit"
            );
            for (index, (cloak, previous)) in updated.cloaks.iter().zip(&before.cloaks).enumerate() {
                assert_ne!(
                    cloak, previous,
                    "{id} frame {frame}: the update did not simulate cloak {index}"
                );
            }
            drop(scene.prepare(size, &assets, STEP, video).unwrap());
            assert_eq!(
                select_progress(&mut scene, point),
                updated,
                "{id} frame {frame}: the draw advanced the scene"
            );
        }
    }
}
