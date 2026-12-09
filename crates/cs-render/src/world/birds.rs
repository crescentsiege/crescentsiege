//! Draw flying zone birds as animated shapes (WRN-057, ZON-081).

use std::time::Duration;

use cs_formats::shape::{EvaluationError, Transform};
use cs_formats::zone::Zone;
use cs_world::zone::{BirdFlight, BirdRates, FrameError};
use glam::{DMat4, DQuat, Vec3};

use crate::passes::ClassicFrame;
use crate::shading::Camera;
use crate::{GpuDevice, RenderError};

use super::objects::{
    ShapeRenderSettings, ShapeResources,
    shape::{ShapeInstance, ShapeRenderView},
};

#[derive(Debug, thiserror::Error)]
pub enum BirdError {
    #[error("no shape for bird asset {0}")]
    MissingShape(String),
    #[error(transparent)]
    Flight(#[from] FrameError),
    #[error(transparent)]
    Shape(#[from] EvaluationError),
}

/// Birds in file order, each with its own flight, shape animation and progressive detail.
#[derive(Debug)]
pub struct ZoneBirds<'a> {
    birds: Vec<(BirdFlight<'a>, ShapeInstance<'a>)>,
}

impl<'a> ZoneBirds<'a> {
    /// Construct from a validated zone. Supply the session's bird random stream.
    pub fn new(
        zone: &'a Zone,
        rates: BirdRates,
        mut random: impl FnMut() -> u64,
        mut resolve: impl FnMut(&str) -> Option<&'a ShapeResources>,
    ) -> Result<Self, BirdError> {
        let birds = zone
            .birds
            .iter()
            .map(|bird| {
                let shape =
                    resolve(&bird.shape).ok_or_else(|| BirdError::MissingShape(bird.shape.clone()))?;
                Ok((
                    BirdFlight::new(bird, rates, &mut random),
                    ShapeInstance::new(shape),
                ))
            })
            .collect::<Result<_, BirdError>>()?;
        Ok(Self { birds })
    }

    pub fn world_matrices(&self) -> impl ExactSizeIterator<Item = DMat4> + '_ {
        self.birds.iter().map(|(flight, _)| flight.world_matrix())
    }

    /// Advances the birds and prepares their shapes, whose sway (MESH-042) draws its words from `sway_random`.
    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        camera: Camera,
        elapsed: Duration,
        settings: ShapeRenderSettings,
        sway_random: &mut impl FnMut() -> u64,
    ) -> Result<(), BirdError> {
        let view = ShapeRenderView::new(camera);
        for (flight, shape) in &mut self.birds {
            flight.advance(elapsed.as_secs_f64())?;
            let transform = Transform {
                translation: flight.position().as_vec3().to_array(),
                rotation: DQuat::from_rotation_y(flight.heading()).as_quat().to_array(),
                ..Transform::default()
            };
            shape.prepare(gpu, &view, settings, elapsed, (transform, None), sway_random)?;
        }
        Ok(())
    }

    /// Visits the prepared bird triangles at their active progressive detail.
    pub fn for_each_triangle(&self, mut emit: impl FnMut([Vec3; 3])) {
        for (_, shape) in &self.birds {
            shape.for_each_triangle(&mut emit);
        }
    }

    pub fn submit<'frame>(&'frame self, frame: &mut ClassicFrame<'frame>) -> Result<(), RenderError> {
        for (_, shape) in &self.birds {
            shape.submit(frame)?;
        }
        Ok(())
    }
}
