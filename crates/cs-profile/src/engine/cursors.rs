//! The cursor map and hardware cursor image contract (UIS-071, PLAT-023).

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use cs_formats::{
    cursor::{CursorShape, CursorState},
    texture::{self, DeviceCaps, Payload, PixelFormat, TextureShape},
};
use cs_pack_core::{AssetId, AssetKind};
use toml::{Table, Value};

use super::{
    front::{Check, Checked},
    ui::CURSORS_FILE,
};
use crate::ProfileSource;

const MAX_SIDE: u32 = 128;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CursorImage {
    pub asset: AssetId,
    pub hotspot: [u32; 2],
}

#[derive(Debug, Clone)]
pub struct CursorFrame {
    pub image: CursorImage,
    pub time: Duration,
}

#[derive(Debug, Clone)]
pub enum CursorEntry {
    Shape(CursorShape),
    Image {
        image: CursorImage,
        shape: CursorShape,
    },
    Animation {
        frames: Vec<CursorFrame>,
        shape: CursorShape,
    },
}

#[derive(Debug, Clone, Default)]
pub struct CursorMap {
    entries: BTreeMap<(Option<u32>, CursorState), CursorEntry>,
    nations: BTreeSet<u32>,
}

impl CursorMap {
    pub fn from_document(doc: &Table) -> Checked<Self> {
        let at = Check::root(CURSORS_FILE);
        at.fields(doc, &["shared", "nations"])?;
        let mut result = Self::default();
        if let Some(shared) = doc.get("shared") {
            result.parse_entries(&at.at("shared"), None, shared)?;
        }
        if let Some(nations) = doc.get("nations") {
            let at = at.at("nations");
            let nations = at.table(nations)?;
            at.require(nations.len() <= 16, "expected at most 16 nation tables")?;
            for (id, table) in nations {
                let at = at.at(id);
                let nation: u32 = id.parse().map_err(|_| at.error("expected a nation ID"))?;
                at.require(id == &nation.to_string(), "expected a decimal nation ID")?;
                result.nations.insert(nation);
                result.parse_entries(&at, Some(nation), table)?;
            }
        }
        Ok(result)
    }

    fn parse_entries(&mut self, at: &Check<'_>, nation: Option<u32>, value: &Value) -> Checked {
        for (name, value) in at.table(value)? {
            let at = at.at(name);
            let state = CursorState::from_name(name).ok_or_else(|| at.error("unknown cursor state"))?;
            self.entries.insert((nation, state), parse_entry(&at, value)?);
        }
        Ok(())
    }

    pub fn entries(&self) -> &BTreeMap<(Option<u32>, CursorState), CursorEntry> {
        &self.entries
    }

    pub fn validate_nations(&self, ids: &[u32]) -> Checked {
        for id in &self.nations {
            Check::root(CURSORS_FILE)
                .at("nations")
                .at(id)
                .require(ids.contains(id), "unknown nation ID")?;
        }
        Ok(())
    }

    /// Visit each image reference with its source key for diagnostics.
    pub fn validate_images(&self, mut check: impl FnMut(&CursorImage) -> Result<(), String>) -> Checked {
        for (&(nation, state), entry) in &self.entries {
            let at = Check::root(CURSORS_FILE);
            let at = nation.map_or_else(|| at.at("shared"), |id| at.at("nations").at(id));
            let at = at.at(state.as_str());
            let mut check =
                |at: Check<'_>, image: &CursorImage| check(image).map_err(|message| at.error(message));
            match entry {
                CursorEntry::Shape(_) => {}
                CursorEntry::Image { image, .. } => check(at, image)?,
                CursorEntry::Animation { frames, .. } => {
                    for (i, frame) in frames.iter().enumerate() {
                        check(at.at("frames").at(i), &frame.image)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn parse_entry(at: &Check<'_>, value: &Value) -> Checked<CursorEntry> {
    if value.is_str() {
        return parse_shape(at, value).map(CursorEntry::Shape);
    }
    let table = at.table(value)?;
    let shape = table.get("shape").map_or(Ok(CursorShape::Default), |value| {
        parse_shape(&at.at("shape"), value)
    })?;
    if let Some(frames) = table.get("frames") {
        at.fields(table, &["frames", "shape"])?;
        let at = at.at("frames");
        let frames = at
            .array(frames, 1, 16)?
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let at = at.at(i);
                let frame = at.table(frame)?;
                at.fields(frame, &["image", "hotspot", "time"])?;
                let time = at.at("time").number(at.get(frame, "time")?, 0.01, 10.0)?;
                Ok(CursorFrame {
                    image: parse_image(&at, frame)?,
                    time: Duration::from_secs_f64(time),
                })
            })
            .collect::<Checked<_>>()?;
        Ok(CursorEntry::Animation { frames, shape })
    } else {
        // A table with only a shape is also used as the fallback when an image is unavailable.
        at.fields(table, &["image", "hotspot", "shape"])?;
        if !table.contains_key("image") && !table.contains_key("hotspot") && table.contains_key("shape") {
            return Ok(CursorEntry::Shape(shape));
        }
        Ok(CursorEntry::Image {
            image: parse_image(at, table)?,
            shape,
        })
    }
}

fn parse_shape(at: &Check<'_>, value: &Value) -> Checked<CursorShape> {
    CursorShape::from_name(at.string(value)?).ok_or_else(|| at.error("unknown system cursor shape"))
}

fn parse_image(at: &Check<'_>, table: &Table) -> Checked<CursorImage> {
    let asset = at
        .named(table, "image")?
        .parse()
        .map_err(|error| at.at("image").error(format!("invalid texture asset ID: {error}")))?;
    let mut hotspot = [0; 2];
    if let Some(value) = table.get("hotspot") {
        let at = at.at("hotspot");
        for (i, (item, out)) in at.array(value, 2, 2)?.iter().zip(&mut hotspot).enumerate() {
            *out = at.at(i).int(item, 0, i64::from(MAX_SIDE - 1))? as u32;
        }
    }
    Ok(CursorImage { asset, hotspot })
}

/// Straight-alpha RGBA8 pixels of a texture's top level, row by row from the top left ([`decode_rgba`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl CursorImage {
    pub fn load(&self, source: &dyn ProfileSource) -> Result<CursorPixels, String> {
        let bytes = read_texture(source, self.asset.as_str())?;
        self.decode(&bytes)
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<CursorPixels, String> {
        let pixels = decode_rgba(self.asset.as_str(), bytes, MAX_SIDE)?;
        let [x, y] = self.hotspot;
        if x >= pixels.width || y >= pixels.height {
            return Err(format!("image {}: hotspot lies outside the image", self.asset));
        }
        Ok(pixels)
    }
}

/// Reads the bytes of a texture asset for [`decode_rgba`]. An asset the source knows to be of another kind is
/// refused.
pub fn read_texture(source: &dyn ProfileSource, id: &str) -> Result<Vec<u8>, String> {
    if source
        .asset_kind(id)
        .is_some_and(|kind| kind != AssetKind::Texture)
    {
        return Err(format!("image {id} must be a texture asset"));
    }
    source
        .read(id, texture::MAX_ASSET_BYTES)
        .map_err(|error| format!("image {id}: {error}"))
}

/// Decodes the top level of a 2D texture with an uncompressed colour payload (R8G8B8A8, B8G8R8A8 or packed
/// 16-bit, TEX-002) into straight-alpha RGBA8, each side 1 to `max_side` px. Used for hardware cursors
/// (UIS-071) and the window icon (PLAT-013).
pub fn decode_rgba(asset: &str, bytes: &[u8], max_side: u32) -> Result<CursorPixels, String> {
    let error = |reason: &str| format!("image {asset}: {reason}");
    let texture = texture::read(bytes).map_err(|e| error(&e.to_string()))?;
    let info = texture.info();
    let Payload::Native(format @ (PixelFormat::Rgba8 | PixelFormat::Bgra8 | PixelFormat::Packed16(_))) =
        info.payload
    else {
        return Err(error("expected an RGBA8, BGRA8 or packed 16-bit colour payload"));
    };
    if info.shape != TextureShape::D2 || info.width > max_side || info.height > max_side {
        return Err(error(&format!(
            "expected a 2D texture with each side 1 to {max_side} px"
        )));
    }
    let mut rgba = texture::prepare_top(&texture, DeviceCaps::default())
        .map_err(|e| error(&e.to_string()))?
        .into_owned();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        if format == PixelFormat::Bgra8 {
            pixel.swap(0, 2);
        }
        let [r, g, b, alpha] = pixel;
        if info.premultiplied_alpha && *alpha > 0 {
            let a = u32::from(*alpha);
            for channel in [r, g, b] {
                *channel = ((u32::from(*channel) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Ok(CursorPixels {
        width: info.width,
        height: info.height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_formats::texture::{ColorSpace, Packed16, Supercompression, TextureInfo, WriteTexture};

    #[test]
    fn t_uis_06_cursor_images_use_the_top_mip_and_expand_colour_to_rgba() {
        let image = CursorImage {
            asset: "cursor.ktx2".parse().unwrap(),
            hotspot: [1, 1],
        };
        for (format, pixel, rgba) in [
            (PixelFormat::Rgba8, &[1, 2, 3, 0][..], [1, 2, 3, 0]),
            (PixelFormat::Bgra8, &[3, 2, 1, 4][..], [1, 2, 3, 4]),
            (
                PixelFormat::Packed16(Packed16::R5G6B5),
                &[0xe0, 0x07][..],
                [0, 255, 0, 255],
            ),
            (
                PixelFormat::Packed16(Packed16::A1R5G5B5),
                &[0x1f, 0x00][..],
                [0, 0, 255, 0],
            ),
            (
                PixelFormat::Packed16(Packed16::A4R4G4B4),
                &[0x00, 0xff][..],
                [255, 0, 0, 255],
            ),
        ] {
            let bytes = texture::write(&WriteTexture {
                info: TextureInfo {
                    width: 2,
                    height: 2,
                    shape: TextureShape::D2,
                    payload: Payload::Native(format),
                    color_space: ColorSpace::Linear,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: texture::Metadata {
                        lowq_skip: Some(1),
                        ..Default::default()
                    },
                },
                supercompression: Supercompression::Zstd,
                levels: &[&pixel.repeat(4), &vec![0; pixel.len()]],
                global_data: &[],
            })
            .unwrap();
            assert!(image.decode(&bytes[..15]).is_err());
            let decoded = image.decode(&bytes).unwrap();
            assert_eq!((decoded.width, decoded.height), (2, 2));
            assert_eq!(decoded.rgba, rgba.repeat(4), "{format:?}");
        }
    }
}
