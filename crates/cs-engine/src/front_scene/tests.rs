use std::{collections::BTreeMap, fs, path::Path, sync::Arc, time::Duration};

use cs_pack_core::Limits;
use cs_platform::{config::Registry, window::PixelSize};
use cs_profile::engine::front::CameraPath;
use cs_render::{
    GpuDevice, OffscreenTarget, RenderSettings,
    shading::{Light, LightKind},
};
use glam::Vec3;

use super::{
    SelectCamera, SelectDescriptor, SelectScene, SelectVideo, SlotSummary, presentation::SelectZone,
};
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

const SCENE_ID: &str = "profile/front/scenes/select.toml";
const BACKDROP_ID: &str = "profile/front/scenes/backdrop.toml";
const OPENING_ID: &str = "profile/front/camera/opening.toml";

fn write(root: &Path, id: &str, text: &str) {
    let path = root.join(id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn append(root: &Path, id: &str, text: &str) {
    let prefix = fs::read_to_string(root.join(id)).unwrap();
    write(root, id, &format!("{prefix}\n{text}"));
}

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

// GST-120: a create preview placed after the scene was loaded gets its weapon glow loaded into the scene's effects.
#[test]
fn t_gst_120_create_preview_with_weapon_glow_loads_its_effects() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fixture(root);
    let effects = tempfile::tempdir().unwrap();
    cs_testdata::generate_with_capture_assets(effects.path()).unwrap();
    let boards = "fx/boards.cseffect";
    fs::create_dir_all(root.join("fx")).unwrap();
    fs::copy(effects.path().join(boards), root.join(boards)).unwrap();
    write(
        root,
        "fx/blade.csglow",
        &format!("effect = '{boards}'\njitter_steps = 1\n"),
    );
    append(
        root,
        "tables/effects.toml",
        "[[row]]\nid = 2\neffect = 'fx/blade.csglow'\n",
    );
    let items = fs::read_to_string(root.join("tables/items.toml")).unwrap();
    let blade = items.split("[[row]]").nth(1).unwrap();
    append(
        root,
        "tables/items.toml",
        &format!(
            "[[row]]{}\nglow_effect = 2\n",
            blade.replace("id = 1001", "id = 1002")
        ),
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
    let size = PixelSize::new(96, 72);
    let gpu = GpuDevice::headless().unwrap();
    let mut assets = Assets::new(gpu, resolver, profile, &render).unwrap();
    let video = SelectVideo {
        shadows: false,
        ..SelectVideo::default()
    };
    let scene = |assets: &mut Assets, equipment: &[(u8, u32)]| {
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
    };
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

// ZON-094: the character-selection scene loads its zone row without the row's `preload` list,
// which a world entry of the same row loads and holds. (It posts no arrival notice either: the
// select screen has no HUD, which is where the notice lives.)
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
