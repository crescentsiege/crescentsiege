//! WRN-052 insertion point for the effect renderer in the classic shapes pass.

use super::{ClassicFrame, ScenePass};
use crate::RenderError;

impl<'a> ClassicFrame<'a> {
    pub(crate) fn submit_zone_object(
        &mut self,
        submit_shape: impl FnOnce(&mut Self) -> Result<(), RenderError>,
        submit_effect: impl FnOnce(&mut Self) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let shapes = self.stage_draws(ScenePass::Shapes).len();
        let transparent = self.stage_draws(ScenePass::Transparent).len();
        submit_shape(self)?;
        if self.stage_draws(ScenePass::Shapes).len() > shapes
            || self.stage_draws(ScenePass::Transparent).len() > transparent
        {
            submit_effect(self)?;
        }
        Ok(())
    }

    /// Draw unblended object effects at the current point in the shapes pass (WRN-052).
    /// Blended parts join the effect transparent queue with their own depth states.
    pub fn submit_object_effects(
        &mut self,
        submit: impl FnOnce(&mut Self) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let previous = std::mem::replace(&mut self.effects.object_pass, true);
        let result = submit(self);
        self.effects.object_pass = previous;
        result
    }
}
