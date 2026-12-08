//! Fixed camera and environment inputs shared by UI capture hosts.

use cs_render::shading::{Camera, CameraSettings};

use crate::{assets::Result, scene::CaptureWorld};

use super::model::{self, Capture, Viewport};

pub fn setup(capture: &Capture, view_distance: Option<u16>) -> Result<Option<CaptureWorld>> {
    let Some(input) = &capture.camera else {
        return Ok(None);
    };
    let size = capture.viewport.ok_or("capture requires a viewport")?;
    let (camera, lens, environment_camera) = camera(input, size)?;
    Ok(Some(CaptureWorld {
        fog_start: 0.0,
        view: camera,
        lens,
        environment_camera,
        view_distance,
        date: capture.date,
        time: capture
            .time_of_day
            .ok_or("world camera capture requires time_of_day")?,
        weather: capture.weather.ok_or("world camera capture requires weather")?,
        settle: capture.settle,
    }))
}

pub fn camera(
    input: &model::Camera,
    size: Viewport,
) -> Result<(Camera, CameraSettings, cs_world::environment::Camera)> {
    let lens = CameraSettings {
        fov_y: input.vertical_fov_deg.to_radians(),
        near: input.near,
        far: input.far,
    };
    let camera = Camera::perspective(
        input.position.into(),
        input.look_at.into(),
        input.up.into(),
        lens.fov_y,
        size.width as f32 / size.height as f32,
        lens.near,
        lens.far,
    )?;
    let environment_camera = cs_world::environment::Camera {
        eye: input.position.map(f64::from),
        look_at: input.look_at.map(f64::from),
        player: None,
    };
    Ok((camera, lens, environment_camera))
}
