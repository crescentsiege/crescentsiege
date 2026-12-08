//! GPU staging and PNG publication for the next presented frame (PLAT-051).

use std::io::{self, BufWriter};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc2822};

use crate::window::PixelSize;

/// The readback copy recorded on the render thread, ahead of submission.
#[derive(Debug)]
pub struct ScreenshotCopy {
    image: wgpu::Texture,
    buffer: wgpu::Buffer,
    size: PixelSize,
    stride: u32,
    bgra: bool,
}

impl ScreenshotCopy {
    /// A copy-compatible target in exactly the same format as the presented frame.
    pub fn new(device: &wgpu::Device, size: PixelSize, format: wgpu::TextureFormat) -> io::Result<Self> {
        let bgra = match format.remove_srgb_suffix() {
            wgpu::TextureFormat::Bgra8Unorm => true,
            wgpu::TextureFormat::Rgba8Unorm => false,
            _ => return Err(io::Error::other("unsupported screenshot colour format")),
        };
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        if !size.is_valid_request()
            || size.width > device.limits().max_texture_dimension_2d
            || size.height > device.limits().max_texture_dimension_2d
        {
            return Err(io::Error::other("invalid screenshot dimensions"));
        }
        let stride = size.width * 4;
        let stride = stride.div_ceil(alignment) * alignment;
        let bytes = u64::from(stride) * u64::from(size.height);
        if bytes == 0 || bytes > device.limits().max_buffer_size || usize::try_from(bytes).is_err() {
            return Err(io::Error::other("screenshot exceeds the GPU readback limits"));
        }
        let image = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("screenshot output"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            image,
            buffer,
            size,
            stride,
            bgra,
        })
    }

    pub fn view(&self) -> wgpu::TextureView {
        self.image.create_view(&Default::default())
    }

    pub fn record(self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) -> ScreenshotReadback {
        encoder.copy_texture_to_buffer(
            self.image.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.stride),
                    rows_per_image: Some(self.size.height),
                },
            },
            extent(self.size),
        );
        let (done, mapped) = mpsc::channel();
        encoder.map_buffer_on_submit(&self.buffer, wgpu::MapMode::Read, .., move |status| {
            let _ = done.send(status);
        });
        ScreenshotReadback {
            device: device.clone(),
            buffer: self.buffer,
            size: self.size,
            stride: self.stride,
            bgra: self.bgra,
            mapped,
        }
    }
}

fn extent(size: PixelSize) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size.width,
        height: size.height,
        depth_or_array_layers: 1,
    }
}

/// The copy recorded in a command encoder, ready to associate with its submission.
#[derive(Debug)]
pub struct ScreenshotReadback {
    device: wgpu::Device,
    buffer: wgpu::Buffer,
    size: PixelSize,
    stride: u32,
    bgra: bool,
    mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl ScreenshotReadback {
    pub fn submitted(self, submission: wgpu::SubmissionIndex) -> SubmittedScreenshot {
        SubmittedScreenshot {
            copy: self,
            submission,
        }
    }
}

/// A submitted copy. Only the screenshot worker waits for and reads the mapped bytes.
#[derive(Debug)]
pub struct SubmittedScreenshot {
    copy: ScreenshotReadback,
    submission: wgpu::SubmissionIndex,
}

impl SubmittedScreenshot {
    pub fn read(self) -> io::Result<ScreenshotImage> {
        const TIMEOUT: Duration = Duration::from_secs(5);
        let ScreenshotReadback {
            device,
            buffer,
            mapped,
            size,
            stride,
            bgra,
        } = self.copy;
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(self.submission),
                timeout: Some(TIMEOUT),
            })
            .map_err(io::Error::other)?;
        // A poll on the render thread can take the callback just as the fence completes.
        mapped
            .recv_timeout(TIMEOUT)
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        let rgb = {
            let view = buffer.slice(..).get_mapped_range().map_err(io::Error::other)?;
            let mut rgb = Vec::new();
            rgb.try_reserve_exact(size.width as usize * size.height as usize * 3)
                .map_err(io::Error::other)?;
            for row in view.chunks_exact(stride as usize) {
                for &[r, g, b, _] in row.as_chunks::<4>().0.iter().take(size.width as usize) {
                    rgb.extend_from_slice(&if bgra { [b, g, r] } else { [r, g, b] });
                }
            }
            rgb
        };
        buffer.unmap();
        Ok(ScreenshotImage { size, rgb })
    }
}

#[derive(Debug)]
pub struct ScreenshotImage {
    pub size: PixelSize,
    pub rgb: Vec<u8>,
}

/// Saves a complete image under the first available name. Publishing is atomic, including when
/// another process saves in the same second. Failed encodes leave no partial screenshot.
pub fn save(
    folder: &Path,
    realm: &str,
    software: &str,
    captured: OffsetDateTime,
    image: ScreenshotImage,
) -> io::Result<String> {
    let local = captured.to_offset(UtcOffset::local_offset_at(captured).unwrap_or(UtcOffset::UTC));
    save_local(folder, realm, software, local, image)
}

pub fn save_local(
    folder: &Path,
    realm: &str,
    software: &str,
    local: OffsetDateTime,
    image: ScreenshotImage,
) -> io::Result<String> {
    let timestamp = local
        .format(time::macros::format_description!(
            "[year][month][day]-[hour][minute][second]"
        ))
        .map_err(io::Error::other)?;
    let stem = format!("{realm}-{timestamp}");
    let name = |suffix| {
        if suffix == 1 {
            format!("{stem}.png")
        } else {
            format!("{stem}-{suffix}.png")
        }
    };
    crate::fs::validate_file_name(&name(1))?;
    std::fs::create_dir_all(folder)?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
    {
        let mut output = BufWriter::new(temporary.as_file_mut());
        let mut encoder = png::Encoder::new(&mut output, image.size.width, image.size.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.add_text_chunk("Software".into(), software.into())?;
        encoder.add_text_chunk(
            "Creation Time".into(),
            local.format(&Rfc2822).map_err(io::Error::other)?,
        )?;
        let mut png = encoder.write_header()?;
        png.write_image_data(&image.rgb)?;
        png.finish()?;
        io::Write::flush(&mut output)?;
    }
    temporary.as_file().sync_all()?;
    for suffix in 1..=u32::MAX {
        let name = name(suffix);
        match temporary.persist_noclobber(folder.join(&name)) {
            Ok(_) => return Ok(name),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => temporary = error.file,
            Err(error) => return Err(error.error),
        }
    }
    Err(io::Error::other("screenshot names exhausted"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use time::macros::datetime;

    #[test]
    fn t_set_14_png_metadata_collision_and_folder_failure() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("screenshots");
        let time = datetime!(2026-04-05 09:08:07 -04:00);
        let software = "cs-client 1.2.3";
        let rgb = [0, 1, 2, 254, 253, 255];
        let save = |folder: &Path| {
            save_local(
                folder,
                "fixture",
                software,
                time,
                ScreenshotImage {
                    size: PixelSize::new(2, 1),
                    rgb: rgb.to_vec(),
                },
            )
        };
        for expected in [
            "fixture-20260405-090807.png",
            "fixture-20260405-090807-2.png",
            "fixture-20260405-090807-3.png",
        ] {
            assert_eq!(save(&folder).unwrap(), expected);
            let path = folder.join(expected);
            let mut png = png::Decoder::new(BufReader::new(std::fs::File::open(&path).unwrap()))
                .read_info()
                .unwrap();
            let info = png.info();
            assert!(info.srgb.is_some());
            assert_eq!(info.bit_depth, png::BitDepth::Eight);
            assert_eq!(info.color_type, png::ColorType::Rgb);
            assert_eq!((info.width, info.height), (2, 1));
            assert_eq!(
                info.uncompressed_latin1_text
                    .iter()
                    .map(|chunk| (chunk.keyword.as_str(), chunk.text.as_str()))
                    .collect::<Vec<_>>(),
                [
                    ("Software", software),
                    ("Creation Time", "Sun, 05 Apr 2026 09:08:07 -0400")
                ],
            );
            let mut decoded = [0; 6];
            png.next_frame(&mut decoded).unwrap();
            assert_eq!(decoded, rgb);
            assert!(save(&path).is_err()); // A file occupies the requested directory.
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
    }
}
