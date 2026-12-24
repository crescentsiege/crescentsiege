//! GST-083 to GST-087 camera and spotlight playback, and the login scene's camera (GST-040A).

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use cs_profile::{Profile, engine::front::CameraPath};
use cs_render::shading::Light;
use glam::{Quat, Vec3};

use super::{
    SelectDescriptor,
    descriptor::{FixedView, OpenPer, OpeningPose, SelectSlot},
};
use crate::assets::Result;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraPose {
    pub eye: Vec3,
    pub look_at: Vec3,
    pub up: Vec3,
}

impl CameraPose {
    fn sample(path: &CameraPath, time: f64) -> Self {
        let (eye, look_at) = path.sample(time);
        Self {
            eye: eye.into(),
            look_at: look_at.into(),
            up: path.up.into(),
        }
    }

    /// GST-040A `view`: the fixed pose, up +Y.
    fn fixed(view: FixedView) -> Self {
        Self {
            eye: Vec3::from_array(view.eye),
            look_at: Vec3::from_array(view.at),
            up: Vec3::Y,
        }
    }

    fn facing(slot: Option<&SelectSlot>) -> Self {
        let (position, heading) = slot.map_or((Vec3::ZERO, 0.0), |slot| {
            (Vec3::from_array(slot.position), slot.heading)
        });
        Self {
            eye: position + Quat::from_rotation_y(heading) * Vec3::new(0.0, 1.5, 4.0),
            look_at: position + Vec3::Y,
            up: Vec3::Y,
        }
    }
}

#[derive(Debug, Clone)]
struct Playback {
    id: String,
    time: f64,
    pending: bool,
    duration: f64,
}

impl Playback {
    fn playing(&self) -> bool {
        self.pending || self.time < self.duration
    }
}

/// Drives slot changes and the camera independently of assets and the GPU after construction.
#[derive(Debug, Clone)]
pub struct SelectCamera {
    pub(super) descriptor: Arc<SelectDescriptor>,
    paths: Arc<BTreeMap<String, CameraPath>>,
    path: Option<Playback>,
    pose: CameraPose,
    in_view: Option<u8>,
    chosen: Option<u8>,
    inner: f64,
    /// GST-080B: the cursor is inside `start_region` this frame.
    hover: bool,
}

impl SelectCamera {
    pub fn new(descriptor: SelectDescriptor, profile: &Profile) -> Result<Self> {
        let paths = descriptor
            .data
            .opening
            .iter()
            .chain(descriptor.data.moves.iter().map(|m| &m.path))
            .map(|id| {
                let path = profile
                    .front_data()
                    .camera_paths
                    .get(id)
                    .ok_or_else(|| format!("{}: missing camera path {id}", descriptor.id))?;
                Ok((id.clone(), path.clone()))
            })
            .collect::<Result<_>>()?;
        Ok(Self::with_paths(descriptor, paths))
    }

    /// GST-040A: the login scene's camera. Its slots, moves and spot are ignored: no slot is in view, and only the
    /// opening path is read. Without an opening path the camera stays at `view`.
    pub fn login(descriptor: SelectDescriptor, profile: &Profile) -> Result<Self> {
        let paths = descriptor
            .data
            .opening
            .iter()
            .map(|id| {
                let path = profile
                    .front_data()
                    .camera_paths
                    .get(id)
                    .ok_or_else(|| format!("{}: missing camera path {id}", descriptor.id))?;
                Ok((id.clone(), path.clone()))
            })
            .collect::<Result<_>>()?;
        Ok(Self::login_with_paths(descriptor, paths))
    }

    pub(super) fn login_with_paths(
        descriptor: SelectDescriptor,
        paths: BTreeMap<String, CameraPath>,
    ) -> Self {
        let pose = descriptor
            .data
            .view
            .map_or_else(|| CameraPose::facing(None), CameraPose::fixed);
        let mut camera = Self {
            descriptor: Arc::new(descriptor),
            paths: Arc::new(paths),
            path: None,
            pose,
            in_view: None,
            chosen: None,
            inner: 0.0,
            hover: false,
        };
        if let Some(id) = camera.descriptor.data.opening.clone() {
            let before_end = camera.descriptor.data.camera_before_opening == OpeningPose::End;
            camera.start_path(&id, true, before_end);
        }
        camera
    }

    pub(super) fn with_paths(descriptor: SelectDescriptor, paths: BTreeMap<String, CameraPath>) -> Self {
        let in_view = descriptor.first_slot();
        let pose = CameraPose::facing(in_view.and_then(|index| descriptor.slot(index)));
        let mut camera = Self {
            descriptor: Arc::new(descriptor),
            paths: Arc::new(paths),
            path: None,
            pose,
            in_view,
            chosen: None,
            inner: 0.0,
            hover: false,
        };
        if let Some(id) = camera.descriptor.data.opening.clone() {
            let before_end = camera.descriptor.data.camera_before_opening == OpeningPose::End;
            camera.start_path(&id, true, before_end);
        } else if let Some(view) = camera.descriptor.data.view {
            // GST-080A: with no opening path the camera starts at the scene's `view`.
            camera.pose = CameraPose::fixed(view);
        } else if let Some(slot) = in_view {
            camera.cut_to(slot);
        }
        camera
    }

    pub fn descriptor(&self) -> &SelectDescriptor {
        &self.descriptor
    }

    pub fn pose(&self) -> CameraPose {
        self.pose
    }

    pub fn in_view(&self) -> Option<u8> {
        self.in_view
    }

    pub fn chosen(&self) -> Option<u8> {
        self.chosen
    }

    pub fn path(&self) -> Option<(&str, f64)> {
        self.path.as_ref().map(|path| (path.id.as_str(), path.time))
    }

    pub fn playing(&self) -> bool {
        self.path.as_ref().is_some_and(Playback::playing)
    }

    /// GST-080B: the front end reports each frame, before [`Self::advance`], whether the cursor is inside the scene's
    /// `start_region`.
    pub fn set_hover(&mut self, inside: bool) {
        self.hover = inside;
    }

    /// Whether the slot in view is *lit*: with `light_on = "hover"` (GST-080B) while the cursor is inside
    /// `start_region`, no path plays and nothing is chosen; with `light_on = "slot"` always.
    pub fn lit(&self) -> bool {
        !self.descriptor.light_on_hover() || (self.hover && !self.playing() && self.chosen.is_none())
    }

    pub fn move_to(&mut self, slot: u8) -> bool {
        let Some(from) = self.in_view else { return false };
        if from == slot || self.playing() || self.chosen.is_some() || self.descriptor.slot(slot).is_none() {
            return false;
        }
        self.in_view = Some(slot);
        // GST-080B: a hover-lit spot keeps its value across a path.
        if !self.descriptor.light_on_hover() {
            self.inner = 0.0;
        }
        let path = self
            .descriptor
            .data
            .moves
            .iter()
            .find(|m| m.from == from && m.to == slot);
        if let Some(id) = path.map(|m| m.path.clone()) {
            self.start_path(&id, false, false);
        } else {
            self.path = None;
            self.cut_to(slot);
        }
        true
    }

    /// GST-085 Escape. The pose changes immediately, including before the first opening update.
    pub fn finish_path(&mut self) -> bool {
        let Some(path) = self.path.as_mut().filter(|path| path.playing()) else {
            return false;
        };
        path.pending = false;
        path.time = path.duration;
        if let Some(track) = self.paths.get(&path.id) {
            self.pose = CameraPose::sample(track, path.time);
        }
        true
    }

    /// The screen calls this after confirming that its slot in view is occupied.
    pub fn choose(&mut self) -> bool {
        if self.playing() || self.chosen.is_some() || self.in_view.is_none() {
            return false;
        }
        self.chosen = self.in_view;
        if let Some(spot) = self.descriptor.data.spot {
            self.inner = f64::from(spot.inner_max);
        }
        true
    }

    pub fn clear_choice(&mut self) {
        self.chosen = None;
    }

    /// Call once per shown frame. The first opening update samples exactly time zero.
    pub fn advance(&mut self, dt: Duration) {
        let mut idle = dt.as_secs_f64();
        if let Some(path) = self.path.as_mut().filter(|path| path.playing()) {
            if path.pending {
                idle = 0.0;
                path.pending = false;
            }
            let step = idle.min(path.duration - path.time);
            path.time += step;
            idle -= step;
            if let Some(track) = self.paths.get(&path.id) {
                self.pose = CameraPose::sample(track, path.time);
            }
        }
        if !self.playing()
            && let Some(spot) = self.descriptor.data.spot
        {
            let units = match spot.open_per {
                OpenPer::Second => idle,
                OpenPer::Frame => 1.0,
            };
            // GST-080B: the cone grows while lit and shrinks while not, within 0 … `inner_max`.
            let step = if self.lit() { units } else { -units };
            self.inner = (self.inner + spot.open_rate * step).clamp(0.0, f64::from(spot.inner_max));
        }
    }

    pub fn spot(&self) -> Option<Light> {
        // GST-080B: a hover-lit spot is off during a path and not drawn at 0.
        if self.descriptor.light_on_hover() && (self.playing() || self.inner <= 0.0) {
            return None;
        }
        let slot = self.descriptor.slot(self.in_view?)?;
        self.descriptor
            .data
            .spot
            .map(|spot| spot.light(slot, self.inner as f32))
    }

    fn start_path(&mut self, id: &str, pending: bool, before_end: bool) {
        if let Some(track) = self.paths.get(id) {
            let duration = track.duration();
            self.pose = CameraPose::sample(track, if before_end { duration } else { 0.0 });
            self.path = Some(Playback {
                id: id.to_owned(),
                time: 0.0,
                pending,
                duration,
            });
        }
    }

    fn cut_to(&mut self, slot: u8) {
        let opening = &self.descriptor.data.opening;
        let id = opening
            .as_ref()
            .filter(|_| self.descriptor.first_slot() == Some(slot))
            .or_else(|| {
                self.descriptor
                    .data
                    .moves
                    .iter()
                    .find(|m| m.to == slot)
                    .map(|m| &m.path)
            });
        if let Some(track) = id.and_then(|id| self.paths.get(id)) {
            self.pose = CameraPose::sample(track, track.duration());
        }
    }
}
