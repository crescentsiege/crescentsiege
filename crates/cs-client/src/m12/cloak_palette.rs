//! CPU sampling of the texels displayed by the cloak picker.

use std::collections::BTreeMap;

use cs_formats::{
    layout::{
        NodeKind, Rect,
        registry::{Placement, WindowLayout},
    },
    texture::{self, PixelFormat},
};
use cs_profile::ProfileSource;
use cs_ui::{input::CursorPosition, tree::UiTree};

use crate::{front::roles::FrontContent, m12::Lookup};

#[derive(Debug)]
pub(crate) struct Palette {
    width: u32,
    height: u32,
    format: PixelFormat,
    bytes: Vec<u8>,
}

impl Palette {
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        let texture = texture::read(bytes).ok()?;
        let info = texture.info();
        if info.shape != texture::TextureShape::D2 {
            return None;
        }
        let caps = texture::DeviceCaps::default();
        Some(Self {
            width: info.width,
            height: info.height,
            format: texture::target_format(info.payload, caps).ok()?,
            bytes: texture::prepare_top(&texture, caps).ok()?.into_owned(),
        })
    }

    pub(crate) fn sample(
        &self,
        [l, t, r, b]: Rect,
        [u0, v0, u1, v1]: [f32; 4],
        point: CursorPosition,
    ) -> Option<u32> {
        if r <= l || b <= t {
            return None;
        }
        let at = |p: f64, start: i32, end: i32, lo: f32, hi: f32, limit: u32| {
            let fraction = (p - f64::from(start)) / (f64::from(end) - f64::from(start));
            let texel = f64::from(lo) + (f64::from(hi) - f64::from(lo)) * fraction;
            texel.floor().clamp(0.0, f64::from(limit.saturating_sub(1))) as usize
        };
        let x = at(point.x, l, r, u0, u1, self.width);
        let y = at(point.y, t, b, v0, v1, self.height);
        let [red, green, blue] = self.rgb(x, y)?;
        Some(u32::from_be_bytes([0, red, green, blue]))
    }

    fn rgb(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        use PixelFormat::*;
        let (w, h, size) = self.format.block_layout();
        let (w, h, size) = (w as usize, h as usize, size as usize);
        let stride = (self.width as usize).div_ceil(w);
        let index = (y / h)
            .checked_mul(stride)?
            .checked_add(x / w)?
            .checked_mul(size)?;
        let bytes = self.bytes.get(index..index.checked_add(size)?)?;
        let pixel = y % h * w + x % w;
        match self.format {
            Rgba8 => {
                let &[r, g, b, _] = bytes else { return None };
                Some([r, g, b])
            }
            Bgra8 => {
                let &[b, g, r, _] = bytes else { return None };
                Some([r, g, b])
            }
            R8 => Some([*bytes.first()?, 0, 0]),
            Bc4Unorm | Bc4Snorm => {
                let mut channels = [0; 16];
                bcdec_rs::bc4(bytes, &mut channels, 4, self.format == Bc4Snorm);
                Some([
                    normalized_byte(*channels.get(pixel)?, self.format == Bc4Snorm),
                    0,
                    0,
                ])
            }
            Bc5Unorm | Bc5Snorm => {
                let mut channels = [0; 32];
                bcdec_rs::bc5(bytes, &mut channels, 8, self.format == Bc5Snorm);
                let [r, g] = channels.as_chunks::<2>().0.get(pixel).copied()?;
                let signed = self.format == Bc5Snorm;
                Some([normalized_byte(r, signed), normalized_byte(g, signed), 0])
            }
            Bc1Rgb | Bc1Rgba | Bc2 | Bc3 | Bc7 => {
                let mut channels = [0; 64];
                match self.format {
                    Bc1Rgb | Bc1Rgba => bcdec_rs::bc1(bytes, &mut channels, 16),
                    Bc2 => bcdec_rs::bc2(bytes, &mut channels, 16),
                    Bc3 => bcdec_rs::bc3(bytes, &mut channels, 16),
                    _ => bcdec_rs::bc7(bytes, &mut channels, 16),
                }
                let [r, g, b, _] = channels.as_chunks::<4>().0.get(pixel).copied()?;
                Some([r, g, b])
            }
            Packed16(_) => None, // prepare_top expands these formats to RGBA8.
        }
    }
}

fn normalized_byte(byte: u8, signed: bool) -> u8 {
    if signed {
        let value = u16::from((byte as i8).max(0) as u8);
        ((value * 255 + 63) / 127) as u8
    } else {
        byte
    }
}

pub(crate) fn load(content: &FrontContent, source: &dyn ProfileSource) -> BTreeMap<String, Palette> {
    let name = "cloak_palette";
    let Some(window) = content.profile.front_data().windows.get(name) else {
        return BTreeMap::new();
    };
    let layouts: Vec<_> = match &window.layout {
        Some(WindowLayout::Shared(id)) => vec![id],
        Some(WindowLayout::ByNation(ids)) => ids.values().collect(),
        None => Vec::new(),
    };
    let variants = match &window.place {
        Placement::ByWidth(rows) => rows.iter().map(|row| &row.layout).collect(),
        _ => Vec::new(),
    };
    layouts
        .into_iter()
        .chain(variants)
        .filter_map(|asset| {
            let tree = UiTree::new(&content.layouts.get(asset)?.root, Default::default());
            let node = Lookup::new(&crate::hud::windows::BindingTree(&tree), &content.profile, name)?
                .find("img_palette")?;
            let NodeKind::Image {
                texture: Some(id), ..
            } = &tree.node(node)?.kind
            else {
                return None;
            };
            let bytes = source.read(id, texture::MAX_ASSET_BYTES).ok()?;
            Some((id.clone(), Palette::read(&bytes)?))
        })
        .collect()
}
