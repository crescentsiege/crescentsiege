//! System and image cursors (UIS-070).

pub use cs_formats::cursor::{CursorShape, CursorState};

use std::collections::HashMap;

use cs_formats::layout::Rect;

use crate::{
    UiPlatform,
    draw::{UiDrawList, UiQuad},
    input::CursorPosition,
    placement::UiScale,
    tree::{NodeId, UiTree},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CursorMode {
    #[default]
    System,
    Image,
}

/// A system cursor selected by the host for the current frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemCursor {
    pub shape: CursorShape,
    pub image: Option<usize>,
}

/// Cursor resources resolved by the host from the profile. A nation-specific mapping overrides
/// the shared mapping for that state.
#[derive(Debug, Default)]
pub struct UiCursor {
    pub system: HashMap<(Option<u32>, CursorState), CursorShape>,
    images: HashMap<(Option<u32>, CursorState), CursorImage>,
    pub mode: CursorMode,
    pub state: CursorState,
    pub nation: Option<u32>,
    pub hidden: bool,
    pub system_override: Option<SystemCursor>,
    active_image: Option<UiQuad>,
    scale: Option<UiScale>,
}

#[derive(Debug)]
struct CursorImage {
    quad: UiQuad,
    authored_rect: Rect,
    original_scale: UiScale,
}

impl UiCursor {
    /// Installs an image from a cursor layout. The image mode uses the image's size and UVs.
    pub fn bind_image(
        &mut self,
        nation: Option<u32>,
        state: CursorState,
        layout: &UiTree,
        image: NodeId,
    ) -> bool {
        let (Some(quad), Some(authored_rect)) =
            (layout.image_quad(image, u32::MAX), layout.authored_rect(image))
        else {
            return false;
        };
        self.images.insert(
            (nation, state),
            CursorImage {
                quad,
                authored_rect,
                original_scale: layout.scale(),
            },
        );
        true
    }

    pub fn clear_images(&mut self) {
        self.images.clear();
    }

    #[must_use]
    pub fn image_available(&self) -> bool {
        !self.images.is_empty()
    }

    fn mapping<'a, T>(&self, map: &'a HashMap<(Option<u32>, CursorState), T>) -> Option<&'a T> {
        map.get(&(self.nation, self.state))
            .or_else(|| map.get(&(None, self.state)))
            .or_else(|| map.get(&(self.nation, CursorState::Normal)))
            .or_else(|| map.get(&(None, CursorState::Normal)))
    }

    fn image(&self) -> Option<&CursorImage> {
        (self.mode == CursorMode::Image)
            .then(|| self.mapping(&self.images))
            .flatten()
    }

    pub fn rescale(&mut self, scale: UiScale) {
        self.scale = Some(scale);
    }

    /// Applies the cursor for this frame through the host (UIS-001 step 2, UIS-070).
    pub fn update(&mut self, position: Option<CursorPosition>, platform: &mut dyn UiPlatform) {
        self.active_image = None;
        if self.hidden {
            platform.set_cursor_shape(CursorShape::Hidden);
        } else if self.mode == CursorMode::Image {
            if let (Some(image), Some(position)) = (self.image(), position) {
                let scale = self.scale.unwrap_or(image.original_scale);
                let [left, top, right, bottom] = scale.rect(image.authored_rect);
                let (x, y) = (position.x as f32, position.y as f32);
                let mut quad = image.quad.clone();
                quad.rect = [
                    x,
                    y,
                    x + right.saturating_sub(left) as f32,
                    y + bottom.saturating_sub(top) as f32,
                ];
                quad.filter = scale.filter();
                self.active_image = Some(quad);
            }
            platform.set_cursor_shape(CursorShape::Hidden);
        } else if let Some(cursor) = self.system_override {
            if let Some(id) = cursor.image {
                platform.set_custom_cursor(id, cursor.shape);
            } else {
                platform.set_cursor_shape(cursor.shape);
            }
        } else {
            platform.set_cursor_shape(self.mapping(&self.system).copied().unwrap_or_default());
        }
    }

    /// The image cursor quad [`Self::draw`] appends this frame, if any, so a host can paint beneath it.
    #[must_use]
    pub fn drawn_image(&self) -> Option<&UiQuad> {
        self.active_image.as_ref()
    }

    /// Appends the sampled image cursor above every other UI layer.
    pub fn draw(&self, list: &mut UiDrawList) {
        list.quads.extend(self.active_image.iter().cloned());
    }
}
