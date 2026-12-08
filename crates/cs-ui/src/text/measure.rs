//! Text measurement (UIS-033, UIS-062).

use cs_formats::layout::Font;

use super::WrapMode;

/// Single-line text measurement shared by text controls and entries (UIS-033, UIS-034, UIS-062).
pub trait TextMetrics {
    /// Measures unwrapped, unmarked text using the font's authored point size and the UI scale.
    fn measure(&mut self, font: &Font, scale: f32, text: &str) -> TextMeasurement;

    /// Selects the multiline wrapping policy for controls that use these metrics.
    fn wrap_mode(&self) -> WrapMode {
        WrapMode::Plain
    }

    fn unknown_tags(&self) -> super::markup::UnknownTags {
        super::markup::UnknownTags::Text
    }

    fn shadow_multiline_regular(&self) -> bool {
        false
    }
}

/// Shaped line width, measured cell height and caret stops in physical pixels (UIS-033, UIS-034, UIS-062).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextMeasurement {
    pub width: f32,
    /// Measured cell height before the control's extra line spacing (STR-025).
    pub line_height: f32,
    /// Caret stops in visual order. Bidirectional boundaries may have two stops for one offset.
    pub carets: Vec<CaretPosition>,
}

/// A visual caret stop and its UTF-8 byte offset in the measured line (UIS-034, STR-021).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretPosition {
    pub byte_offset: usize,
    pub x: f32,
}

impl TextMetrics for super::TextEngine {
    fn measure(&mut self, font: &Font, scale: f32, text: &str) -> TextMeasurement {
        self.shape_line(font, scale, text)
            .map(|line| line.measurement)
            .unwrap_or_default()
    }

    fn wrap_mode(&self) -> WrapMode {
        self.wrap_mode
    }

    fn unknown_tags(&self) -> super::markup::UnknownTags {
        self.unknown_tags
    }

    fn shadow_multiline_regular(&self) -> bool {
        self.shadow_multiline_regular
    }
}

impl TextMetrics for super::TextFrame<'_> {
    fn measure(&mut self, font: &Font, scale: f32, text: &str) -> TextMeasurement {
        self.engine.measure(font, scale, text)
    }

    fn wrap_mode(&self) -> WrapMode {
        self.engine.wrap_mode()
    }

    fn unknown_tags(&self) -> super::markup::UnknownTags {
        self.engine.unknown_tags()
    }

    fn shadow_multiline_regular(&self) -> bool {
        self.engine.shadow_multiline_regular()
    }
}
