//! Static and animated images (UIS-032, LAY-022).

use cs_formats::layout::{NodeKind, Rect};

use crate::{NodeId, tree::UiTree};

#[derive(Debug, Default)]
pub struct Image {
    seconds: f64,
    once: bool,
}

impl Image {
    /// Restart playback at frame zero, optionally holding the final frame.
    pub fn restart(&mut self, once: bool) {
        self.seconds = 0.0;
        self.once = once;
    }

    /// Set the playback clock, for example to phase an animation for a capture (REF-019).
    pub fn seek(&mut self, seconds: f64) {
        self.seconds = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
    }

    pub(super) fn tick(&mut self, dt: f64) {
        self.seek(self.seconds + dt);
    }

    pub(super) fn frame(&self, count: usize, fps: f32, loop_phase: f64) -> usize {
        let frame = self.seconds * f64::from(fps);
        if self.once {
            (frame.floor() as usize).min(count.saturating_sub(1))
        } else if count == 0 || fps <= 0.0 {
            0
        } else {
            (frame + loop_phase * count as f64)
                .floor()
                .rem_euclid(count as f64) as usize
        }
    }
}

/// Set a placed image rectangle, including every frame of an animated image.
pub fn set_rect(tree: &mut UiTree, id: NodeId, rect: Rect) {
    let Some(node) = tree.node_mut(id) else { return };
    if let NodeKind::Image { animated, .. } = node.kind {
        node.rect = rect;
        if animated {
            for child in node.children().to_vec() {
                set_rect(tree, child, rect);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Image;

    #[test]
    fn t_ref_01_each_image_loop_spans_its_own_period() {
        let mut image = Image::default();
        image.seek(0.125);
        let runs = |image: &Image, count, fps| {
            (0..4)
                .map(|k| image.frame(count, fps, f64::from(k) / 4.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(runs(&image, 10, 8.0), [1, 3, 6, 8]);
        assert_eq!(runs(&image, 8, 2.0), [0, 2, 4, 6]);
        assert_eq!(runs(&image, 10, 0.0), [0; 4]);
        image.restart(true);
        image.seek(0.125);
        assert_eq!(runs(&image, 10, 8.0), [1; 4]);
    }
}
