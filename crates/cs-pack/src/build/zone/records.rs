use cs_formats::zone;
use cs_pack_core::AssetId;
use serde::Deserialize;

fn identity_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn identity_scale() -> [f32; 3] {
    [1.0; 3]
}

fn one() -> f32 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Placement {
    pub(super) shape: AssetId,
    pub(super) position: [f32; 3],
    #[serde(default = "identity_rotation")]
    rotation: [f32; 4],
    #[serde(default = "identity_scale")]
    scale: [f32; 3],
    #[serde(default)]
    flags: ObjectFlags,
    #[serde(default)]
    event_id: u32,
    #[serde(default)]
    event_kind: u16,
    #[serde(default)]
    nation: u8,
    #[serde(default)]
    link_id: u32,
    #[serde(default)]
    link_state: u32,
}

impl Placement {
    pub(super) fn object(self, shape: u32, home_cell: [u16; 2]) -> zone::Object {
        zone::Object {
            shape,
            position: self.position,
            rotation: self.rotation,
            scale: self.scale,
            home_cell,
            flags: zone::ObjectFlags {
                movable: self.flags.movable,
                server_owned: self.flags.server_owned,
                never_culled: self.flags.never_culled,
                part_collision: self.flags.part_collision,
            },
            event_id: self.event_id,
            event_kind: self.event_kind,
            nation: self.nation,
            link_id: self.link_id,
            link_state: self.link_state,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ObjectFlags {
    movable: bool,
    server_owned: bool,
    never_culled: bool,
    part_collision: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Effect {
    object: u32,
    effect: AssetId,
    #[serde(default)]
    offset: [f32; 3],
    #[serde(default = "one")]
    scale: f32,
    #[serde(default = "identity_rotation")]
    rotation: [f32; 4],
}

impl From<Effect> for zone::ObjectEffect {
    fn from(v: Effect) -> Self {
        Self {
            object: v.object,
            effect: v.effect.to_string(),
            offset: v.offset,
            scale: v.scale,
            rotation: v.rotation,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
enum AreaGeometry {
    Rectangle { min: [f32; 2], max: [f32; 2] },
    Circle { center: [f32; 2], radius: f32 },
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AreaAction {
    #[default]
    None,
    Notice,
    Chat,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Area {
    geometry: AreaGeometry,
    #[serde(default)]
    action: AreaAction,
    #[serde(default)]
    code: u16,
    #[serde(default)]
    colour: u32,
    #[serde(default)]
    timing: [f32; 3],
    #[serde(default)]
    keep_effect: bool,
    #[serde(default)]
    text: String,
}

impl From<Area> for zone::Area {
    fn from(v: Area) -> Self {
        Self {
            shape: match v.geometry {
                AreaGeometry::Rectangle { min, max } => zone::AreaShape::Rectangle(zone::Rect { min, max }),
                AreaGeometry::Circle { center, radius } => zone::AreaShape::Circle { center, radius },
            },
            action: match v.action {
                AreaAction::None => zone::AreaAction::None,
                AreaAction::Notice => zone::AreaAction::Notice,
                AreaAction::Chat => zone::AreaAction::Chat,
            },
            code: v.code,
            colour: v.colour,
            timing: v.timing,
            keep_effect: v.keep_effect,
            text: v.text,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SoundSlot {
    sound: Option<AssetId>,
    interval: f32,
}

impl From<SoundSlot> for zone::SoundSlot {
    fn from(v: SoundSlot) -> Self {
        Self {
            sound: v.sound.map(|id| id.to_string()),
            interval: v.interval,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SoundSet {
    #[serde(default)]
    loops: [SoundSlot; 4],
    #[serde(default)]
    points: [SoundSlot; 4],
    music: Option<AssetId>,
}

impl From<SoundSet> for zone::SoundSet {
    fn from(v: SoundSet) -> Self {
        Self {
            loops: v.loops.map(Into::into),
            points: v.points.map(Into::into),
            music: v.music.map(|id| id.to_string()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SoundArea {
    min: [f32; 2],
    max: [f32; 2],
    set: u16,
}

impl From<SoundArea> for zone::SoundArea {
    fn from(v: SoundArea) -> Self {
        Self {
            rect: zone::Rect {
                min: v.min,
                max: v.max,
            },
            set: v.set,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Light {
    position: [f32; 3],
    diffuse: [f32; 4],
    #[serde(default)]
    specular: [f32; 4],
    #[serde(default)]
    ambient: [f32; 4],
    range: f32,
    attenuation: [f32; 3],
}

impl From<Light> for zone::Light {
    fn from(v: Light) -> Self {
        Self {
            position: v.position,
            diffuse: v.diffuse,
            specular: v.specular,
            ambient: v.ambient,
            range: v.range,
            attenuation: v.attenuation,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Flag {
    position: [f32; 3],
    #[serde(default = "identity_rotation")]
    rotation: [f32; 4],
    #[serde(default = "identity_scale")]
    scale: [f32; 3],
    texture: Option<AssetId>,
    divisions: u8,
    #[serde(default)]
    emblem_slot: u8,
    #[serde(default, rename = "static")]
    is_static: bool,
    speed: f32,
    amplitude: f32,
    width: f32,
    height: f32,
    #[serde(default)]
    last_column_inset: f32,
}

impl From<Flag> for zone::Flag {
    fn from(v: Flag) -> Self {
        Self {
            position: v.position,
            rotation: v.rotation,
            scale: v.scale,
            texture: v.texture.map(|id| id.to_string()),
            divisions: v.divisions,
            emblem_slot: v.emblem_slot,
            is_static: v.is_static,
            speed: v.speed,
            amplitude: v.amplitude,
            width: v.width,
            height: v.height,
            last_column_inset: v.last_column_inset,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bird {
    shape: AssetId,
    pivot: [f32; 3],
    radius: f32,
    #[serde(default)]
    radius_y: f32,
    speed: f32,
    #[serde(default)]
    heading_offset: f32,
}

impl From<Bird> for zone::Bird {
    fn from(v: Bird) -> Self {
        Self {
            shape: v.shape.to_string(),
            pivot: v.pivot,
            radius: v.radius,
            radius_y: v.radius_y,
            speed: v.speed,
            heading_offset: v.heading_offset,
        }
    }
}
