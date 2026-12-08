//! Capture-face raster settings (REF-003).

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hinting {
    None,
    TruetypeV40,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pen {
    Whole,
    Quarter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Advance {
    Round,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RasterTable")]
pub struct RasterSettings {
    pub hinting: Hinting,
    pub pen: Pen,
    pub advance: Option<Advance>,
    table: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RasterTable {
    hinting: Hinting,
    pen: Pen,
    advance: Option<Advance>,
    levels: u16,
    table: Vec<u8>,
}

impl TryFrom<RasterTable> for RasterSettings {
    type Error = &'static str;

    fn try_from(raw: RasterTable) -> Result<Self, Self::Error> {
        let mut settings = Self::new(raw.hinting, raw.pen, raw.levels, raw.table)?;
        settings.advance = raw.advance;
        Ok(settings)
    }
}

impl RasterSettings {
    pub fn new(hinting: Hinting, pen: Pen, levels: u16, table: Vec<u8>) -> Result<Self, &'static str> {
        if !(2..=256).contains(&levels) {
            return Err("raster levels must be between 2 and 256");
        }
        if table.len() != usize::from(levels) {
            return Err("raster table must contain exactly levels alpha values");
        }
        Ok(Self {
            hinting,
            pen,
            advance: None,
            table,
        })
    }

    pub fn alpha(&self, coverage: u8) -> u8 {
        // The denominator is odd, so adding floor(255 / 2) rounds to nearest.
        let level = (usize::from(coverage) * (self.table.len() - 1) + 127) / 255;
        self.table.get(level).copied().unwrap_or_default()
    }
}
