//! Presentation inputs shared by zone and backdrop select scenes.

use cs_formats::mesh::Filter;
use cs_platform::window::PixelSize;
use cs_render::{
    passes::ClassicFrame,
    shading::{Camera, CameraSettings, Light, MAX_LIGHTS},
    world::terrain::{TerrainDetail, TerrainRenderSettings},
};
use cs_world::environment::{Camera as EnvironmentCamera, FogFrame};

use super::descriptor::SceneFog;

use super::{CameraPose, SelectCamera};

#[derive(Debug)]
pub(crate) struct SelectZone {
    pub lens: CameraSettings,
    pub pose: CameraPose,
    pub time_of_day: Option<f64>,
    pub view_distance: Option<u16>,
    fog: Option<SceneFog>,
    fixed_detail: Option<u32>,
    texture_filter: Option<Filter>,
    environment_lights: bool,
    lights: Vec<Light>,
    spot: Option<Light>,
}

impl SelectZone {
    pub(super) fn new(camera: &SelectCamera, view_distance: Option<u16>) -> Self {
        let doc = &camera.descriptor.data;
        Self {
            lens: doc.camera.into(),
            pose: camera.pose(),
            time_of_day: doc.time_of_day,
            view_distance,
            fog: doc.fog,
            fixed_detail: (doc.terrain_fixed_detail != 0).then_some(u32::from(doc.terrain_fixed_detail)),
            texture_filter: doc.texture_filter.force(),
            environment_lights: doc.environment_lights,
            lights: doc.lights.iter().copied().map(Light::from).collect(),
            spot: camera.spot(),
        }
    }

    pub(crate) fn update(&mut self, camera: &SelectCamera, view_distance: Option<u16>) {
        self.pose = camera.pose();
        self.spot = camera.spot();
        self.view_distance = view_distance;
    }

    pub(crate) fn camera(
        &self,
        size: PixelSize,
        pixels: f32,
        visible: f32,
    ) -> Result<Camera, cs_render::shading::CameraError> {
        let aspect = size.width as f32 / size.height as f32;
        let mut camera = self
            .lens
            .camera(self.pose.eye, self.pose.look_at, self.pose.up, aspect, None)?;
        // GST-083 fixes the projection. WRN-001 still limits the distance for zone culling and fog.
        camera.far = camera.far.min(visible);
        Ok(camera.with_pixel_center_offset(size, pixels))
    }

    pub(crate) fn environment_camera(&self) -> EnvironmentCamera {
        EnvironmentCamera {
            eye: self.pose.eye.as_dvec3().to_array(),
            look_at: self.pose.look_at.as_dvec3().to_array(),
            player: None,
        }
    }

    pub(crate) fn fog(&self, fog: &mut FogFrame) {
        if let Some(scene_fog) = self.fog {
            scene_fog.apply(fog);
        }
    }

    /// GST-081 (Q-2277): a scene with no zone draws its `fog` too, measured from the eye; its backdrop colour, the
    /// frame's clear, is not fogged.
    pub(crate) fn backdrop_fog(&self) -> Option<cs_render::shading::Fog> {
        self.fog.map(SceneFog::range_fog)
    }

    pub(crate) fn terrain(&self, settings: &mut TerrainRenderSettings) {
        settings.fixed_detail = self.fixed_detail;
        if self.fixed_detail.is_some() {
            settings.detail = TerrainDetail::Classic;
        }
    }

    pub(crate) fn filter(&self, frame: &mut ClassicFrame<'_>) {
        frame.use_scene_texture_filter(self.texture_filter);
    }

    pub(crate) fn lights(&self, lights: &mut Vec<Light>, environment_count: usize) {
        lights.truncate(if self.environment_lights {
            environment_count
        } else {
            0
        });
        lights.extend(
            self.lights
                .iter()
                .copied()
                .chain(self.spot)
                .take(MAX_LIGHTS - lights.len()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front_scene::tests::motion;

    #[test]
    fn gst_089_select_terrain_applies_fixed_detail_and_texture_filter() {
        for (settings, detail, filter) in [
            ("", Some(10), None),
            (
                "terrain_fixed_detail = 6\ntexture_filter = 'linear'",
                Some(6),
                Some(Filter::Linear),
            ),
            ("terrain_fixed_detail = 0\ntexture_filter = 'setting'", None, None),
        ] {
            let camera = motion(settings);
            let frame = SelectZone::new(&camera, None);
            let mut terrain = TerrainRenderSettings {
                detail: TerrainDetail::Full,
                fixed_detail: Some(25),
                ..Default::default()
            };
            frame.terrain(&mut terrain);
            assert_eq!(terrain.fixed_detail, detail);
            assert_eq!(
                terrain.detail,
                if detail.is_some() {
                    TerrainDetail::Classic
                } else {
                    TerrainDetail::Full
                }
            );
            assert_eq!(frame.texture_filter, filter);
        }
    }
}
