//! Synthetic package contents and recordings for T-REF-01 and the headless sound exit check.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use cs_formats::effect::{
    self, BillboardMode, BillboardPart, Effect, EffectPart, EmitKind, FaceCamera, GroundPart, MeshPart,
    PartCommon, PartKind, ParticlePart,
};
use cs_formats::mesh::BlendFactor;

use crate::Error;

const BOARDS: &str = "fx/boards.cseffect";
const PARTICLES: &str = "fx/particles.cseffect";
const ACTOR: &str = "characters/capture.cschr";
const SOUND: &str = "snd/capture-tone.flac";

pub(crate) fn add_assets(files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
    let common = PartCommon {
        state: 0b0001_0010,
        src_factor: BlendFactor::SrcAlpha,
        dst_factor: BlendFactor::InvSrcAlpha,
        start_time: 0.0,
        life: 0.6,
        fade_in: 0.0,
        fade_out: 0.0,
        hide_time: 0.0,
        show_time: 0.0,
        offset: [0.0; 3],
        velocity: [0.0; 3],
        acceleration: [0.0; 3],
        spin: [0.0; 3],
        frame_rate: 30.0,
        frame_flags: 1,
        frames: vec![
            Some("textures/seq_frame_0.ktx2".into()),
            Some("textures/seq_frame_1.ktx2".into()),
        ],
    };
    let billboard = EffectPart {
        common: PartCommon {
            offset: [0.0, 0.9, -0.8],
            ..common.clone()
        },
        kind: PartKind::Billboard(BillboardPart {
            board_count: 1,
            mode: BillboardMode::Screen,
            flags: 0,
            width: 0.8,
            height: 0.7,
            camera_pull: 0.0,
            grow: [0.0; 2],
            grow_acceleration: [0.0; 2],
            orientation: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            turn_rate: 0.0,
            turn_axis: [0.0, 1.0, 0.0],
        }),
    };
    let ground = EffectPart {
        common: PartCommon {
            frames: vec![Some("textures/seq_frame_2.ktx2".into())],
            ..common.clone()
        },
        kind: PartKind::Ground(GroundPart {
            size: [1.2, 0.7],
            grow: [0.0; 2],
            lift: 0.05,
            flags: 0,
        }),
    };
    let mesh = EffectPart {
        common: PartCommon {
            offset: [0.8, 0.0, 0.0],
            frames: Vec::new(),
            ..common.clone()
        },
        kind: PartKind::Mesh(MeshPart {
            shape: "meshes/shape_banner.glb".into(),
            shape_rate: 12.0,
            flags: 1,
            face_camera: FaceCamera::None,
            uv_scroll: [0.0; 2],
            base_scale: [0.35; 3],
            grow: [0.0; 3],
            grow_acceleration: [0.0; 3],
        }),
    };
    let particle = EffectPart {
        common: PartCommon {
            start_time: 0.15,
            life: 0.12,
            ..common
        },
        kind: PartKind::Particle(ParticlePart {
            max_particles: 3,
            burst: 1,
            emit_kind: EmitKind::Spread,
            flags: 1,
            size_min: 0.1,
            size_max: 0.2,
            life_min: 0.1,
            life_max: 0.2,
            box_min: [-0.1; 3],
            box_max: [0.1; 3],
            emit_interval: 0.01,
            spread: 25.0,
            gather_point: [0.0; 3],
            emit_direction: [0.0, 1.0, 0.0],
            speed: 1.0,
            particle_spin: 0.0,
            gravity: 0.0,
            texture_spin: 0.0,
            grow: [0.0; 2],
            keys: vec![[255; 4]],
            emitter_shape: Some("meshes/shape_banner.glb".into()),
            emitter_rate: 0.0,
        }),
    };
    for (id, parts) in [
        (BOARDS, vec![billboard.clone(), ground, mesh]),
        (PARTICLES, vec![billboard, particle]),
    ] {
        let bytes = effect::write(&Effect {
            life: 0.0,
            speed: 0.0,
            shake_delay: 0.0,
            forward: -1,
            flags: 0,
            parts,
        })
        .map_err(|error| Error::ProfileOrTable {
            asset_id: id.into(),
            message: error.to_string(),
        })?;
        files.insert(id.into(), bytes);
    }
    files.insert(ACTOR.into(), ACTOR_DATA.as_bytes().to_vec());
    files.insert("characters/capture.csclips".into(), CLIPS.as_bytes().to_vec());
    files.insert("tables/looks.toml".into(), LOOKS.as_bytes().to_vec());
    files.insert("tables/effects.toml".into(), EFFECTS.as_bytes().to_vec());
    let mut sounds = String::new();
    for id in 11..=15 {
        let _ = writeln!(
            sounds,
            "[[row]]\nid = {id}\nasset = {SOUND:?}\nkind = 'positional'\nmax_instances = 0"
        );
    }
    files.insert("tables/sound.toml".into(), sounds.into_bytes());
    files.insert(
        SOUND.into(),
        include_bytes!("../fixtures/captures/tone.flac").to_vec(),
    );
    Ok(())
}

const ACTOR_DATA: &str = r#"
skeleton = "characters/hero/hero.skel.glb"
timeline = "characters/hero/hero.timeline.glb"
clips = "characters/capture.csclips"
"#;

const CLIPS: &str = r#"
[[clip]]
name = "idle"
start = 0
end = 30
events = [{ kind = "sound0", frame = 3 }, { kind = "sound1", frame = 4 }]

[[clip]]
name = "walk"
start = 30
end = 60
events = [{ kind = "sound0", frame = 38 }, { kind = "sound1", frame = 53 }]

[[clip]]
name = "attack"
start = 60
end = 90
events = [{ kind = "sound0", frame = 74 }, { kind = "sound1", frame = 80 }]

[[clip]]
name = "death"
start = 90
end = 120
events = [{ kind = "sound0", frame = 96 }, { kind = "sound1", frame = 99 }]
"#;

const LOOKS: &str = r#"
[[row]]
id = 1
label = "Synthetic sound actor"
character = "characters/capture.cschr"
sound_move = 11
sound_attack = 12
sound_breathe = 13
sound_death_a = 14
sound_death_b = 15
"#;

const EFFECTS: &str = r#"
[[row]]
id = 1
effect = "fx/boards.cseffect"
sound = 11

[[row]]
id = 2
effect = "fx/particles.cseffect"

[[row]]
id = 3
sound = 12

[[row]]
id = 4
"#;

const VIEW: &str = r##"
[camera]
position = [0, 2, 6]
look_at = [0, 0.7, 0]
up = [0, 1, 0]
vertical_fov_deg = 45
near = 0.05
far = 100

[viewport]
width = 96
height = 72

[scene]
clear_colour = "#223344"
"##;

fn shot_scene(asset: &str, trigger: f64, heading: f64) -> String {
    format!(
        "{VIEW}\n[[scene.objects]]\nasset = {asset:?}\ntrigger = {trigger:.15}\nheading = {heading:.15}\n"
    )
}

pub(crate) fn recordings(root: &Path) -> Result<(), Error> {
    let write = |folder: &str, name: &str, content: &str| -> Result<(), Error> {
        let folder = root.join(folder);
        fs::create_dir_all(&folder).map_err(|source| Error::Io {
            path: folder.clone(),
            source,
        })?;
        let path = folder.join(name);
        fs::write(&path, content).map_err(|source| Error::Io { path, source })
    };
    let sequence = |id: &str| {
        format!(
            "id = {id:?}\nkind = 'sequence'\ntolerance = {{ channel = 0, within = 1, mean = 0, reason = 'Synthetic reproduction' }}\n"
        )
    };
    let board_scene = shot_scene(BOARDS, 1.0 / 30.0, std::f64::consts::FRAC_PI_2);
    write(
        "fx/fixed",
        "capture.toml",
        &format!(
            "{}\n{board_scene}\n[sequence]\nrate = 30\nstart = 0\ncount = 2\nfiles = 'frame-%02d.png'\n",
            sequence("fx/boards"),
        ),
    )?;
    let particle_scene = shot_scene(PARTICLES, 0.0, 0.0);
    write(
        "fx/uneven",
        "capture.toml",
        &format!(
            "{}\n{particle_scene}\n[[frames]]\nfile = 'first.png'\nt = 0\n[[frames]]\nfile = 'particle.png'\nt = 0.2\n[[frames]]\nfile = 'last.png'\nt = 0.8\n",
            sequence("fx/particles"),
        ),
    )?;

    for (name, frame, play, tolerance, lines) in [
        (
            "walk",
            34,
            "loop",
            0.00001,
            "0.133333333333333,0,sound_move,11\n0.633333333333333,1,sound_move,11\n",
        ),
        (
            "attack",
            70,
            "loop",
            0.00001,
            "0.133333333333333,sound_mark_0,sound_attack,12\n0.333333333333333,sound_mark_1,sound_attack,12\n",
        ),
        ("idle", 0, "loop", 0.1, "0.1,0,sound_breathe,13\n"),
        (
            "death",
            90,
            "once",
            1.4,
            "0.2,0,sound_death_a|sound_death_b,14|15\n",
        ),
    ] {
        let folder = format!("sound/{name}");
        let action = if name == "death" { "die" } else { name };
        write(
            &folder,
            "capture.toml",
            &format!(
                "id = {folder:?}\nkind = 'timing'\n[[scene.objects]]\nasset = {ACTOR:?}\nclip = {name:?}\nframe = {frame}\nplay = {play:?}\naction = {action:?}\n[timing]\nstart = 'initial pose'\nfile = 'events.csv'\ntolerance = {tolerance}\ncolumns = ['t', 'mark', 'sound_column', 'sound_id']\n",
            ),
        )?;
        write(
            &folder,
            "events.csv",
            &format!("t,mark,sound_column,sound_id\n{lines}"),
        )?;
    }

    write(
        "sound/effect-trigger",
        "capture.toml",
        &format!(
            r#"
id = "sound/effect-trigger"
kind = "timing"
[camera]
position = [0, 0, 20]
look_at = [0, 0, 0]
up = [0, 1, 0]
vertical_fov_deg = 45
near = 0.05
far = 100
[settings]
"audio.effect_distance" = 20
[[scene.objects]]
asset = {BOARDS:?}
position = [3, 0, 4]
trigger = 0
[timing]
start = "first effect request"
file = "events.csv"
tolerance = 0.00001
columns = ["t", "effect_capture", "effect_row", "sound_id", "sound_file"]
"#
        ),
    )?;
    write(
        "sound/effect-trigger",
        "events.csv",
        "t,effect_capture,effect_row,sound_id,sound_file\n0,fx/boards,1,11,snd/capture-tone.flac\n0,fx/particles,2,99,\n0.010,,3,12,\n0.02,,4,0,\n",
    )
}
