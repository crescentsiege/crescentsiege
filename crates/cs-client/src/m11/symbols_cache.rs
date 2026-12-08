//! CSC-080: on-disk PNGs are scoped by realm and world.

use std::{
    fs::{self, File, FileTimes},
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits};

const MAX_FILE: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Pixels {
    pub size: [u8; 2],
    pub rgba: Vec<u8>,
}

impl Pixels {
    pub fn read(path: &Path, format: Option<ImageFormat>, size: [u8; 2]) -> Option<Self> {
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_FILE {
            return None;
        }
        let format = format.unwrap_or_else(|| {
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                ImageFormat::Png
            } else if bytes.starts_with(b"BM") {
                ImageFormat::Bmp
            } else {
                ImageFormat::Tga
            }
        });
        let cursor = Cursor::new(&bytes);
        let mut bmp_alpha = None;
        let image = match format {
            ImageFormat::Png => {
                let decoder = image::codecs::png::PngDecoder::with_limits(cursor, limits(size)).ok()?;
                decode(decoder, size)?
            }
            ImageFormat::Bmp => {
                // The source contract admits only uncompressed 24/32-bit BMPs.
                let header = u32::from_le_bytes(bytes.get(14..18)?.try_into().ok()?);
                let (bits, compression) = if header == 12 {
                    (u16::from_le_bytes(bytes.get(24..26)?.try_into().ok()?), 0)
                } else {
                    (
                        u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?),
                        u32::from_le_bytes(bytes.get(30..34)?.try_into().ok()?),
                    )
                };
                if !bytes.starts_with(b"BM") || !matches!(bits, 24 | 32) || compression != 0 {
                    return None;
                }
                let image = decode(image::codecs::bmp::BmpDecoder::new(cursor).ok()?, size)?;
                if bits == 32 {
                    let offset = u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?) as usize;
                    let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
                    bmp_alpha = Some((bytes.get(offset..)?, height > 0));
                }
                image
            }
            ImageFormat::Tga => {
                let depth = *bytes.get(16)?;
                if !matches!(*bytes.get(2)?, 2 | 10) || !matches!(depth, 24 | 32) {
                    return None;
                }
                // The depth determines whether true-colour pixels carry alpha.
                let descriptor = bytes.get_mut(17)?;
                *descriptor = (*descriptor & 0xf0) | if depth == 32 { 8 } else { 0 };
                let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
                reader.limits(limits(size));
                decode(reader.into_decoder().ok()?, size)?
            }
            _ => return None,
        };
        let mut rgba = image.into_rgba8().into_raw();
        if let Some((source, bottom_up)) = bmp_alpha {
            let stride = usize::from(size[0]) * 4;
            let height = usize::from(size[1]);
            for (y, row) in rgba.chunks_exact_mut(stride).enumerate() {
                let source_y = if bottom_up { height - 1 - y } else { y };
                let source = source.get(source_y * stride..(source_y + 1) * stride)?;
                for (pixel, original) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.as_chunks::<4>().0)
                {
                    let [_, _, _, alpha] = pixel;
                    let [_, _, _, original_alpha] = original;
                    *alpha = *original_alpha;
                }
            }
        }
        Some(Self { size, rgba })
    }

    pub fn normalise(&mut self) {
        for pixel in self.rgba.as_chunks_mut::<4>().0 {
            let [r, g, b, a] = pixel;
            if *a < 128 {
                *pixel = [0; 4];
            } else {
                *a = 255;
                for channel in [r, g, b] {
                    let top = *channel >> 3;
                    *channel = (top << 3) | (top >> 2);
                }
            }
        }
    }
}

fn limits([width, height]: [u8; 2]) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(width.into());
    limits.max_image_height = Some(height.into());
    limits.max_alloc = Some(MAX_FILE);
    limits
}

fn decode(mut decoder: impl ImageDecoder, [width, height]: [u8; 2]) -> Option<DynamicImage> {
    if decoder.dimensions() != (width.into(), height.into()) {
        return None;
    }
    decoder.set_limits(limits([width, height])).ok()?;
    DynamicImage::from_decoder(decoder).ok()
}

#[derive(Debug)]
pub(super) struct Cache {
    realm: PathBuf,
    world: PathBuf,
    max: usize,
}

impl Cache {
    pub fn new(realm_cache: &Path, world: u16, max: usize) -> Self {
        let realm = realm_cache.join("symbols");
        let cache = Self {
            world: realm.join(world.to_string()),
            realm,
            max,
        };
        cache.trim();
        cache
    }

    pub fn load(&self, clan: u32, version: u16, size: [u8; 2]) -> Option<Pixels> {
        let path = self.path(clan, version);
        let pixels = Pixels::read(&path, Some(ImageFormat::Png), size);
        if pixels.is_some() {
            if let Ok(file) = File::options().write(true).open(&path) {
                let _ = file.set_times(FileTimes::new().set_modified(SystemTime::now()));
            }
        } else {
            let _ = fs::remove_file(path);
        }
        pixels
    }

    pub fn store(&self, clan: u32, version: u16, pixels: &Pixels) -> io::Result<()> {
        if self.max == 0 {
            return Ok(());
        }
        let mut png = Vec::new();
        let [width, height] = pixels.size.map(u32::from);
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&pixels.rgba, width, height, image::ExtendedColorType::Rgba8)
            .map_err(io::Error::other)?;
        fs::create_dir_all(&self.world)?;
        cs_platform::fs::atomic_write(self.path(clan, version), &png)?;
        self.remove_versions(clan, Some(version));
        self.trim();
        Ok(())
    }

    pub fn remove_versions(&self, clan: u32, keep: Option<u16>) {
        for (path, (id, version)) in files(&self.world) {
            if id == clan && Some(version) != keep {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn trim(&self) {
        let mut files: Vec<_> = entries(&self.realm)
            .filter(|entry| {
                entry.file_type().is_ok_and(|kind| kind.is_dir())
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.parse::<u16>().is_ok())
            })
            .flat_map(|entry| files(&entry.path()))
            .map(|(path, _)| {
                let time = path.metadata().and_then(|metadata| metadata.modified()).ok();
                (time, path)
            })
            .collect();
        if files.len() > self.max {
            files.sort_unstable();
            let remove = files.len() - self.max;
            for (_, path) in files.into_iter().take(remove) {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn path(&self, clan: u32, version: u16) -> PathBuf {
        self.world.join(format!("{clan}_{version}.png"))
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = fs::DirEntry> + use<> {
    fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok)
}

fn files(dir: &Path) -> impl Iterator<Item = (PathBuf, (u32, u16))> + use<> {
    entries(dir).filter_map(|entry| {
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
        let name = entry.file_name();
        let (clan, version) = name.to_str()?.strip_suffix(".png")?.split_once('_')?;
        Some((entry.path(), (clan.parse().ok()?, version.parse().ok()?)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_csc_07_normalisation_uses_the_css_085_alpha_boundary() {
        let mut pixels = Pixels {
            size: [2, 1],
            rgba: vec![255, 128, 7, 127, 255, 128, 7, 128],
        };
        pixels.normalise();
        assert_eq!(pixels.rgba, [0, 0, 0, 0, 255, 132, 0, 255]);
    }

    // T-CSC-07: exercise disk retention with deterministic last-use times.
    #[test]
    fn t_csc_07_png_cache_preserves_recency_and_evicts_versions() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::new(dir.path(), 9, 2);
        let size = [8, 8];
        let pixels = Pixels {
            size,
            rgba: [12, 40, 80, 100].repeat(64),
        };
        cache.store(1, u16::MAX, &pixels).unwrap();
        cache.store(2, 1, &pixels).unwrap();
        for path in [cache.path(1, u16::MAX), cache.path(2, 1)] {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
                .unwrap();
        }
        assert_eq!(cache.load(1, u16::MAX, size).unwrap().rgba, pixels.rgba);
        cache.store(3, 1, &pixels).unwrap();
        assert!(!cache.path(2, 1).exists());
        assert!(cache.path(1, u16::MAX).exists());
        assert!(cache.path(3, 1).exists());
        cache.store(1, 1, &pixels).unwrap();
        assert!(!cache.path(1, u16::MAX).exists());
        assert!(cache.load(1, 1, [9, 8]).is_none());
        assert!(!cache.path(1, 1).exists());
        Cache::new(dir.path(), 9, 0);
        assert!(!cache.path(3, 1).exists());
    }
}
