//! Runtime projection of the validated GST-080 document.

use cs_formats::{mesh::Filter, table::Value};
use cs_profile::Profile;
use cs_render::{
    Color,
    shading::{CameraSettings, Light, LightKind},
};
use cs_world::environment::{FogCurve, FogFrame};
use glam::Vec3;
use serde::Deserialize;

use crate::{assets::Result, scene::Placement};

#[derive(Debug, Clone)]
pub struct SelectDescriptor {
    pub(crate) id: String,
    pub(super) data: Document,
}

impl SelectDescriptor {
    /// Resolve the nation's scene. An unmapped nation has no authored scene.
    pub fn for_nation(profile: &Profile, nation: u32) -> Result<Option<Self>> {
        let id = profile
            .front_data()
            .creation
            .table("nations")
            .and_then(|table| table.get(nation))
            .and_then(|row| match row.get("select_scene") {
                Some(Value::Asset(id) | Value::Str(id)) => Some(id),
                _ => None,
            });
        id.map(|id| Self::load(profile, id)).transpose()
    }

    /// GST-114A (Q-2272): a scene with nothing in it, for a nation with no `select_scene`. The scene host keeps the
    /// create screen's model in it and never draws it.
    pub fn empty(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            data: Document::default(),
        }
    }

    /// Read an already validated scene from the effective profile.
    pub fn load(profile: &Profile, id: &str) -> Result<Self> {
        let doc = profile
            .structured_file(id)
            .ok_or_else(|| format!("missing select scene {id}"))?;
        let data = toml::Value::Table(doc.clone())
            .try_into()
            .map_err(|error| format!("{id}: {error}"))?;
        Ok(Self {
            id: id.to_owned(),
            data,
        })
    }

    pub fn fade_per_second(&self) -> f32 {
        self.data.fade_per_second
    }

    pub fn start_region(&self) -> Option<[f64; 4]> {
        self.data.start_region
    }

    /// GST-080B: whether the slot in view is lit only while the cursor is inside `start_region` (`light_on = "hover"`).
    pub fn light_on_hover(&self) -> bool {
        self.data.light_on == LightOn::Hover
    }

    /// GST-080A: the sound ID played once, not positional, each time a `moves` path starts (not for the opening path
    /// or a cut).
    pub fn move_sound(&self) -> Option<u32> {
        self.data.move_sound
    }

    pub fn slot_order(&self) -> impl Iterator<Item = u8> + '_ {
        self.order(&self.data.slot_order)
    }

    pub fn create_order(&self) -> impl Iterator<Item = u8> + '_ {
        self.order(&self.data.create_order)
    }

    fn order<'a>(&'a self, order: &'a [u8]) -> impl Iterator<Item = u8> + 'a {
        let count = if order.is_empty() {
            self.data.slots.len() as u8
        } else {
            0
        };
        order.iter().copied().chain(0..count)
    }

    pub fn first_slot(&self) -> Option<u8> {
        self.data.first_slot.or_else(|| self.create_order().next())
    }

    pub fn slot(&self, index: u8) -> Option<&SelectSlot> {
        self.data.slots.iter().find(|slot| slot.index == index)
    }

    /// GST-040A: the scene `front.login.scene` names; `None` without one. A name the store lacks is an error.
    pub fn for_login(profile: &Profile) -> Result<Option<Self>> {
        cs_profile::engine::front::login_scene(profile)
            .map(|id| Self::load(profile, &id))
            .transpose()
    }

    /// The scene's profile asset ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// GST-040A: the sound played in place of the front-end music on the login screen.
    pub fn sound(&self) -> Option<SceneSound> {
        self.data.sound
    }

    pub fn backdrop(&self) -> Color {
        let [a, r, g, b] = self.data.backdrop.to_be_bytes().map(|v| f64::from(v) / 255.0);
        Color { r, g, b, a }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub(super) struct Document {
    pub zone: Option<String>,
    backdrop: u32,
    pub time_of_day: Option<f64>,
    pub terrain_fixed_detail: u8,
    pub texture_filter: TextureFilter,
    pub camera: Lens,
    pub fog: Option<SceneFog>,
    pub opening: Option<String>,
    pub camera_before_opening: OpeningPose,
    slots: Vec<SelectSlot>,
    slot_order: Vec<u8>,
    first_slot: Option<u8>,
    create_order: Vec<u8>,
    pub moves: Vec<Move>,
    pub lights: Vec<AuthoredLight>,
    pub environment_lights: bool,
    pub spot: Option<Spot>,
    pub clips: Clips,
    pub chosen_blend: f32,
    pub plug_joints: HandJoints,
    fade_per_second: f32,
    start_region: Option<[f64; 4]>,
    /// GST-040A: the login screen's fixed camera pose; GST-080A: at character select, the pose on entry when there is
    /// no `opening` path.
    pub view: Option<FixedView>,
    /// GST-080A: static models drawn with the scene's lights before the slot characters.
    pub objects: Vec<SceneObject>,
    /// GST-080A, GST-080B: when the slot in view is lit.
    pub light_on: LightOn,
    /// GST-080A: the sound played each time a `moves` path starts.
    move_sound: Option<u32>,
    /// GST-040A: the login screen's screen quads.
    pub images: Vec<SceneImage>,
    /// GST-040A: the login screen's characters.
    pub figures: Vec<Figure>,
    sound: Option<SceneSound>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            zone: None,
            backdrop: 0xff00_0000,
            time_of_day: None,
            terrain_fixed_detail: 10,
            texture_filter: TextureFilter::Setting,
            camera: Lens::default(),
            fog: None,
            opening: None,
            camera_before_opening: OpeningPose::Start,
            slots: Vec::new(),
            slot_order: Vec::new(),
            first_slot: None,
            create_order: Vec::new(),
            moves: Vec::new(),
            lights: Vec::new(),
            environment_lights: true,
            spot: None,
            clips: Clips::default(),
            chosen_blend: 0.6,
            plug_joints: HandJoints::default(),
            fade_per_second: 0.2588,
            start_region: None,
            view: None,
            objects: Vec::new(),
            light_on: LightOn::Slot,
            move_sound: None,
            images: Vec::new(),
            figures: Vec::new(),
            sound: None,
        }
    }
}

/// GST-040A `view`: a fixed eye and target, up +Y.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(super) struct FixedView {
    pub eye: [f32; 3],
    pub at: [f32; 3],
}

/// GST-080A `objects`: a static model placed at `position`, turned by `heading` about +Y, under its own stored
/// transform.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct SceneObject {
    pub model: String,
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default)]
    pub heading: f32,
}

/// GST-080A `light_on`: `slot` lights the slot in view as GST-087 says; `hover` only while the cursor is inside
/// `start_region` (GST-080B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LightOn {
    #[default]
    Slot,
    Hover,
}

/// GST-040A `images`: a texture drawn as a screen quad, placed on a 1024 × 768 grid.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct SceneImage {
    pub texture: String,
    pub at: [f64; 2],
    #[serde(default = "unit_scale")]
    pub scale: f64,
}

fn unit_scale() -> f64 {
    1.0
}

/// GST-040A `figures`: a character playing one clip, looped.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct Figure {
    pub model: String,
    pub clip: FigureClip,
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default)]
    pub heading: f32,
}

/// A figure's clip: a name, or a 0-based index into the model's clips.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(super) enum FigureClip {
    Index(usize),
    Name(String),
}

/// GST-040A `sound`: a sound ID restarted from its beginning every `restart_every` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct SceneSound {
    pub sound: u32,
    pub restart_every: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(super) struct SceneFog {
    colour: u32,
    start: f64,
    end: f64,
}

impl SceneFog {
    pub(super) fn apply(self, fog: &mut FogFrame) {
        let [_, r, g, b] = self.colour.to_be_bytes();
        fog.colour = [r, g, b];
        fog.curve = FogCurve::Linear {
            start: self.start,
            end: self.end,
        };
    }

    /// GST-081 (Q-2277): the fog of a scene with no zone, linear in `colour` from `start` to `end` metres measured as
    /// the distance from the eye (ENV-060's `range`).
    pub(super) fn range_fog(self) -> cs_render::shading::Fog {
        let [_, r, g, b] = self.colour.to_be_bytes();
        cs_render::shading::Fog {
            mode: cs_render::shading::FogMode::Linear {
                start: self.start as f32,
                end: self.end as f32,
            },
            measure: cs_render::shading::FogMeasure::Range,
            colour: [r, g, b].map(|channel| f32::from(channel) / 255.0),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(super) enum TextureFilter {
    #[default]
    Setting,
    Linear,
}

impl TextureFilter {
    pub(super) fn force(self) -> Option<Filter> {
        match self {
            Self::Setting => None,
            Self::Linear => Some(Filter::Linear),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
pub(super) struct Lens {
    fov: f32,
    near: f32,
    far: f32,
}

impl Default for Lens {
    fn default() -> Self {
        Self {
            fov: 0.96,
            near: 0.1,
            far: 500.0,
        }
    }
}

impl From<Lens> for CameraSettings {
    fn from(lens: Lens) -> Self {
        Self {
            fov_y: lens.fov,
            near: lens.near,
            far: lens.far,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OpeningPose {
    Start,
    End,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct SelectSlot {
    pub index: u8,
    pub position: [f32; 3],
    pub heading: f32,
    pub create_heading: f32,
    pub spot_from: [f32; 3],
    /// GST-080B: the point the slot's spot aims at, in metres relative to the slot.
    #[serde(default)]
    pub spot_at: [f32; 3],
    /// GST-090A: the uniform scale of the slot's character about its own origin (default 1).
    #[serde(default = "slot_scale")]
    pub scale: f32,
    /// GST-090A: where the GST-120 preview stands in this slot; `None` for `position`.
    #[serde(default)]
    pub create_position: Option<[f32; 3]>,
    /// GST-090A: the GST-120 preview's uniform scale in this slot (default 1).
    #[serde(default = "slot_scale")]
    pub create_scale: f32,
}

fn slot_scale() -> f32 {
    1.0
}

impl SelectSlot {
    /// A slot at `position` with `heading` and `create_heading`, its spot from `spot_from`, and no GST-080B or
    /// GST-090A keys.
    pub fn new(
        index: u8,
        position: [f32; 3],
        heading: f32,
        create_heading: f32,
        spot_from: [f32; 3],
    ) -> Self {
        Self {
            index,
            position,
            heading,
            create_heading,
            spot_from,
            spot_at: [0.0; 3],
            scale: 1.0,
            create_position: None,
            create_scale: 1.0,
        }
    }

    /// GST-091 step 4, GST-090A: where the slot's character stands: at `position` with `heading`, scaled uniformly
    /// by `scale` about its own origin (its hand items, glow and GST-088 shadow with it).
    pub fn placement(&self) -> Placement {
        Placement {
            position: Vec3::from_array(self.position),
            heading: self.heading,
            scale: Vec3::splat(self.scale),
        }
    }

    /// GST-120, GST-090A: where the create preview stands in this slot: at `create_position` (else `position`)
    /// with `create_heading`, scaled uniformly by `create_scale`. The spot (GST-087) stays relative to `position`.
    pub fn create_placement(&self) -> Placement {
        Placement {
            position: Vec3::from_array(self.create_position.unwrap_or(self.position)),
            heading: self.create_heading,
            scale: Vec3::splat(self.create_scale),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct Move {
    pub from: u8,
    pub to: u8,
    pub path: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Directional,
    Point,
    Spot,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(super) struct AuthoredLight {
    kind: Kind,
    #[serde(flatten)]
    fields: LightFields,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
struct LightFields {
    position: [f32; 3],
    direction: [f32; 3],
    diffuse: [f32; 4],
    specular: [f32; 4],
    ambient: [f32; 4],
    range: f32,
    attenuation: [f32; 3],
    falloff: f32,
    inner: f32,
    outer: f32,
}

impl Default for LightFields {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            direction: [0.0, -1.0, 0.0],
            diffuse: [1.0; 4],
            specular: [0.0; 4],
            ambient: [0.0; 4],
            range: f32::MAX,
            attenuation: [1.0, 0.0, 0.0],
            falloff: 1.0,
            inner: 0.0,
            outer: std::f32::consts::PI,
        }
    }
}

impl From<AuthoredLight> for Light {
    fn from(light: AuthoredLight) -> Self {
        let LightFields {
            position,
            direction,
            diffuse: [r, g, b, _],
            specular: [sr, sg, sb, _],
            ambient: [ar, ag, ab, _],
            range,
            attenuation,
            falloff,
            inner,
            outer,
        } = light.fields;
        let position = position.into();
        let direction = direction.into();
        let kind = match light.kind {
            Kind::Directional => LightKind::Directional { direction },
            Kind::Point => LightKind::Point {
                position,
                range,
                attenuation,
            },
            Kind::Spot => LightKind::Spot {
                position,
                direction,
                range,
                attenuation,
                falloff,
                inner,
                outer,
            },
        };
        Self {
            kind,
            diffuse: [r, g, b],
            specular: [sr, sg, sb],
            ambient: [ar, ag, ab],
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
pub(super) struct Spot {
    colour: u32,
    range: f32,
    attenuation: [f32; 3],
    falloff: f32,
    outer: f32,
    pub inner_max: f32,
    pub open_rate: f64,
    pub open_per: OpenPer,
}

impl Default for Spot {
    fn default() -> Self {
        Self {
            colour: 0xffff_ffff,
            range: 6.0,
            attenuation: [0.1, 0.0, 0.0],
            falloff: 20.0,
            outer: 1.5,
            inner_max: 0.5,
            open_rate: 0.6,
            open_per: OpenPer::Second,
        }
    }
}

impl Spot {
    pub fn light(self, slot: &SelectSlot, inner: f32) -> Light {
        let [_, r, g, b] = self.colour.to_be_bytes().map(|v| f32::from(v) / 255.0);
        let from = Vec3::from_array(slot.spot_from);
        let at = Vec3::from_array(slot.spot_at);
        Light {
            kind: LightKind::Spot {
                position: Vec3::from_array(slot.position) + from,
                direction: (at - from).normalize_or_zero(),
                range: self.range,
                attenuation: self.attenuation,
                inner,
                outer: self.outer,
                falloff: self.falloff,
            },
            diffuse: [r, g, b],
            specular: [0.0; 3],
            ambient: [0.0; 3],
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OpenPer {
    Second,
    Frame,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub(super) struct Clips {
    pub waiting: String,
    pub in_view: String,
    pub chosen: String,
}

impl Default for Clips {
    fn default() -> Self {
        Self {
            waiting: "waiting".into(),
            in_view: "in_view".into(),
            chosen: "chosen".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub(super) struct HandJoints {
    pub right: Option<u32>,
    pub left: Option<u32>,
    pub shield: Option<u32>,
}
