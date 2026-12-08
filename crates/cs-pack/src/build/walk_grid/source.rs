use std::{error::Error, io::Cursor};

use cs_formats::walk::{self, Flags, Header};
use cs_pack_core::AssetId;
use serde::de::DeserializeOwned;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) struct Recipe {
    pub(super) origin: [f32; 2],
    pub(super) cell: f32,
    z_high_closed: bool,
    pub(super) mode: Mode,
}

pub(super) enum Mode {
    Image(AssetId),
    Generate,
}

impl Recipe {
    pub(super) fn parse(data: &[u8]) -> Result<Self> {
        let mut keys: toml::Table = toml::from_slice(data)?;
        let origin: [f32; 2] = required(&mut keys, "origin")?;
        if !origin.into_iter().all(f32::is_finite) {
            return Err("origin must contain finite x and z coordinates".into());
        }
        let cell = required(&mut keys, "cell")?;
        if !(walk::MIN_CELL_SIZE..=walk::MAX_CELL_SIZE).contains(&cell) {
            return Err(format!(
                "cell must be in {}..={} metres",
                walk::MIN_CELL_SIZE,
                walk::MAX_CELL_SIZE
            )
            .into());
        }
        let z_high_closed = required(&mut keys, "z_high_closed")?;
        let image = keys.remove("image");
        let generate = keys.remove("generate");
        if let Some(key) = keys.keys().next() {
            return Err(format!("unknown key {key:?}").into());
        }
        let mode = match (image, generate) {
            (Some(value), None) => {
                let image: AssetId = value.try_into().map_err(|error| format!("image: {error}"))?;
                if !image.as_str().ends_with(".png") {
                    return Err("image must name a package-root-relative .png file".into());
                }
                Mode::Image(image)
            }
            (None, Some(toml::Value::Boolean(true))) => Mode::Generate,
            (None, Some(_)) => return Err("generate must be true".into()),
            _ => return Err("expected exactly one of image and generate = true".into()),
        };
        Ok(Self {
            origin,
            cell,
            z_high_closed,
            mode,
        })
    }

    pub(super) fn header(&self, columns: u32, rows: u32, max_bytes: u64) -> Result<(Header, usize)> {
        let header = Header {
            origin: self.origin,
            cell_size: self.cell,
            columns,
            rows,
            flags: Flags {
                z_high_closed: self.z_high_closed,
            },
        };
        header.validate()?;
        let count = header.cell_count().ok_or("walk grid cell count overflow")?;
        if count as u64 > max_bytes {
            return Err(
                format!("walk grid cells exceed the configured asset limit of {max_bytes} bytes").into(),
            );
        }
        Ok((header, count))
    }

    pub(super) fn decode_image(&self, data: &[u8], max_bytes: u64) -> Result<(Header, Vec<u8>)> {
        let mut decoder = png::Decoder::new(Cursor::new(data));
        let info = decoder.read_header_info()?;
        if info.color_type != png::ColorType::Grayscale || info.bit_depth != png::BitDepth::Eight {
            return Err("expected an 8-bit greyscale PNG without alpha".into());
        }
        let (header, count) = self.header(info.width, info.height, max_bytes)?;
        let mut reader = decoder.read_info()?;
        if reader.info().trns.is_some() {
            return Err("expected an 8-bit greyscale PNG without alpha (found tRNS transparency)".into());
        }
        let mut cells = vec![0; count];
        let frame = reader.next_frame(&mut cells)?;
        if (frame.width, frame.height) != (header.columns, header.rows) {
            return Err("PNG default image does not cover the full canvas".into());
        }
        reader.finish()?;
        for pixel in &mut cells {
            *pixel = u8::from(*pixel != 0);
        }
        Ok((header, cells))
    }
}

fn required<T: DeserializeOwned>(keys: &mut toml::Table, key: &str) -> Result<T> {
    keys.remove(key)
        .ok_or_else(|| format!("missing key {key:?}"))?
        .try_into()
        .map_err(|error| format!("{key}: {error}").into())
}
