use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    path::Path,
};

use cs_formats::{
    terrain::{
        self, Cell, ColourMap, Header, LayerBlend, LightMap, Terrain, WaterBody, WaterKind, WaterVertex,
    },
    texture::{
        self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
        WriteTexture,
    },
};
use cs_pack_core::{AssetId, Limits};
use image::{ColorType, DynamicImage, ImageDecoder, codecs::png::PngDecoder};
use serde::Deserialize;

use crate::files::{self, Context, Result};

pub(super) const SOURCE_SUFFIX: &str = ".terrain.toml";

#[derive(Default)]
pub(super) struct Sources {
    recipes: BTreeMap<AssetId, Source>,
    images: BTreeSet<AssetId>,
}

impl Sources {
    pub(super) fn discover(folder: &Path, limits: &Limits) -> Result<Self> {
        let mut sources = Self::default();
        cs_pack_core::folder::walk(folder, "", &mut |path, id| -> Result<()> {
            if id.as_str().ends_with(SOURCE_SUFFIX) {
                super::check_count(sources.recipes.len() + 1, limits, &path)?;
                let recipe: Source =
                    toml::from_slice(&files::read(&path, limits.max_asset_size)?).at(&path)?;
                recipe.check_images().at(&path)?;
                sources.images.extend(recipe.images().cloned());
                sources.recipes.insert(id, recipe);
            }
            Ok(())
        })?;
        Ok(sources)
    }

    pub(super) fn is_image(&self, source: &AssetId) -> bool {
        self.images.contains(source)
    }

    pub(super) fn build(
        &self,
        folder: &Path,
        source: &AssetId,
        max_bytes: u64,
    ) -> Result<(Vec<u8>, Textures)> {
        let recipe = self.recipes.get(source).ok_or("missing terrain recipe")?;
        let stem = source
            .as_str()
            .strip_suffix(SOURCE_SUFFIX)
            .ok_or("invalid terrain source path")?;
        recipe.build(folder, stem, max_bytes)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    samples_per_side: u32,
    cell_size: f32,
    #[serde(default)]
    origin: [f32; 2],
    layer_blend: Blend,
    height: Height,
    tile_image: AssetId,
    tile_textures: Vec<String>,
    colour_map: Colour,
    light_map: Option<LightMapSource>,
    #[serde(default)]
    water: Vec<Water>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Blend {
    Add,
    Over,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Height {
    image: AssetId,
    range: [f32; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Colour {
    image: AssetId,
    #[serde(default = "default_patches")]
    patches_per_record: u16,
}

fn default_patches() -> u16 {
    4
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LightMapSource {
    image: AssetId,
    texels_per_cell: u8,
    used_texels: u8,
    #[serde(default = "one")]
    darkness: f32,
}

fn one() -> f32 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Water {
    kind: WaterType,
    columns: u16,
    rows: u16,
    texture: String,
    #[serde(default)]
    caustics: String,
    centre: [f32; 3],
    radius: f32,
    #[serde(default)]
    ceiling: f32,
    #[serde(default)]
    ripple_limit: f32,
    vertices: Vec<Vertex>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WaterType {
    River,
    Pond,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vertex {
    position: [f32; 3],
    colour: u32,
    uv: [f32; 2],
    #[serde(default)]
    bob_offset: f32,
    #[serde(default)]
    bob_dir: i8,
}

impl From<&Water> for WaterBody {
    fn from(body: &Water) -> Self {
        Self {
            kind: match body.kind {
                WaterType::River => WaterKind::River,
                WaterType::Pond => WaterKind::Pond,
            },
            columns: body.columns,
            rows: body.rows,
            texture: body.texture.clone(),
            caustics: body.caustics.clone(),
            bounds: terrain::Sphere {
                centre: body.centre,
                radius: body.radius,
            },
            ceiling: body.ceiling,
            ripple_limit: body.ripple_limit,
            vertices: body
                .vertices
                .iter()
                .map(|v| WaterVertex {
                    position: v.position,
                    colour: v.colour,
                    uv: v.uv,
                    bob_offset: v.bob_offset,
                    bob_dir: v.bob_dir,
                })
                .collect(),
        }
    }
}

type Textures = Vec<(AssetId, Vec<u8>)>;

impl Source {
    fn images(&self) -> impl Iterator<Item = &AssetId> {
        [&self.height.image, &self.tile_image, &self.colour_map.image]
            .into_iter()
            .chain(self.light_map.iter().map(|map| &map.image))
    }

    fn check_images(&self) -> Result<()> {
        let height = self.height.image.as_str();
        if !height.ends_with(".png") && !height.ends_with(".f32") && !height.ends_with(".raw") {
            return Err("height.image must name a .png, .f32 or .raw file".into());
        }
        for id in self.images().skip(1) {
            if !id.as_str().ends_with(".png") {
                return Err(format!("{id}: tile, colour-map and light-map images must be PNG files").into());
            }
        }
        // Source images are consumed by this recipe, so they cannot also be packer control files.
        for id in self.images() {
            if ["profile/", "tables/", "strings/"]
                .iter()
                .any(|prefix| id.as_str().starts_with(prefix))
            {
                return Err(format!(
                    "{id}: terrain input images must be outside profile/, tables/ and strings/"
                )
                .into());
            }
        }
        Ok(())
    }

    fn build(&self, folder: &Path, stem: &str, max_bytes: u64) -> Result<(Vec<u8>, Textures)> {
        let n = self.samples_per_side;
        if !(terrain::MIN_SAMPLES..=terrain::MAX_SAMPLES).contains(&n)
            || !(n - 1).is_multiple_of(terrain::PATCH_CELLS)
        {
            return Err("samples_per_side must be 8k + 1 in 33..=1025".into());
        }
        let side = n - 1;
        let height_path = folder.join(self.height.image.as_str());
        let heights = self
            .height
            .read(&files::read(&height_path, max_bytes)?, n)
            .at(&height_path)?;
        let tile_path = folder.join(self.tile_image.as_str());
        let cells = cells(&files::read(&tile_path, max_bytes)?, side).at(&tile_path)?;
        let mut textures = Vec::new();
        let colour_path = folder.join(self.colour_map.image.as_str());
        let image = crate::read_png(&files::read(&colour_path, max_bytes)?).at(&colour_path)?;
        let colour_map = self
            .colour_map
            .split(image, stem, side, &mut textures)
            .at(&colour_path)?;
        let light_map = self
            .light_map
            .as_ref()
            .map(|map| {
                let path = folder.join(map.image.as_str());
                map.build(&files::read(&path, max_bytes)?, stem, side, &mut textures)
                    .at(&path)
            })
            .transpose()?;

        let data = terrain::write(&Terrain {
            header: Header {
                samples_per_side: n,
                cell_size: self.cell_size,
                origin: self.origin,
                layer_blend: match self.layer_blend {
                    Blend::Add => LayerBlend::Add,
                    Blend::Over => LayerBlend::Over,
                },
                colour_map_double_inset: false,
            },
            heights,
            normals: None,
            cells,
            tiles: Some(self.tile_textures.clone()),
            colour_map: Some(colour_map),
            light_map,
            water: (!self.water.is_empty()).then(|| self.water.iter().map(WaterBody::from).collect()),
        })?;
        Ok((data, textures))
    }
}

impl Height {
    fn read(&self, bytes: &[u8], side: u32) -> Result<Vec<f32>> {
        let [low, high] = self.range;
        if !low.is_finite() || !high.is_finite() || low > high {
            return Err("height.range must be finite and increasing or equal".into());
        }
        if self.image.as_str().ends_with(".png") {
            let decoder = png(bytes, side)?;
            if decoder.color_type() != ColorType::L16 {
                return Err("height.image must be a 16-bit grayscale PNG".into());
            }
            let samples = DynamicImage::from_decoder(decoder)?.into_luma16().into_raw();
            let (low, high) = (f64::from(low), f64::from(high));
            return Ok(samples
                .into_iter()
                .map(|sample| {
                    let t = f64::from(sample) / f64::from(u16::MAX);
                    (low * (1.0 - t) + high * t) as f32
                })
                .collect());
        }

        let (samples, rest) = bytes.as_chunks::<4>();
        if !rest.is_empty() || samples.len() != (side * side) as usize {
            return Err(format!(
                "height.image must contain exactly {side} × {side} little-endian f32 samples"
            )
            .into());
        }
        samples
            .iter()
            .enumerate()
            .map(|(i, sample)| {
                let value = f32::from_le_bytes(*sample);
                if !(low..=high).contains(&value) {
                    return Err(format!("height sample {i} is non-finite or outside height.range").into());
                }
                Ok(value)
            })
            .collect()
    }
}

fn png(bytes: &[u8], side: u32) -> Result<impl ImageDecoder> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(texture::MAX_ASSET_BYTES as u64);
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits)?;
    if decoder.dimensions() != (side, side) {
        return Err(format!("expected a {side} × {side} PNG").into());
    }
    Ok(decoder)
}

fn cells(bytes: &[u8], side: u32) -> Result<Vec<Cell>> {
    let decoder = png(bytes, side)?;
    let depth = decoder.color_type();
    let image = DynamicImage::from_decoder(decoder)?;
    match (depth, image) {
        (ColorType::Rgba8, DynamicImage::ImageRgba8(image)) => {
            image.pixels().map(|p| cell(p.0.map(u16::from), 255)).collect()
        }
        (ColorType::Rgba16, DynamicImage::ImageRgba16(image)) => {
            image.pixels().map(|p| cell(p.0, u16::MAX)).collect()
        }
        _ => Err("tile_image must be an 8-bit or 16-bit RGBA PNG".into()),
    }
}

fn cell([first, second, blue, alpha]: [u16; 4], none: u16) -> Result<Cell> {
    if blue > 15 || alpha > 7 {
        return Err("tile_image requires B in 0..=15 and A in 0..=7".into());
    }
    Ok(Cell {
        tiles: [first, second].map(|v| if v == none { terrain::NO_TILE } else { v }),
        orientations: [(blue & 7) as u8, alpha as u8],
        colour_map_cell: blue & 8 != 0,
    })
}

impl Colour {
    fn split(
        &self,
        image: image::RgbaImage,
        stem: &str,
        side: u32,
        textures: &mut Textures,
    ) -> Result<ColourMap> {
        if self.patches_per_record == 0 {
            return Err("colour_map.patches_per_record must be positive".into());
        }
        let records = (side / terrain::PATCH_CELLS).div_ceil(u32::from(self.patches_per_record));
        let width = image.width();
        if width != image.height() || !width.is_multiple_of(records) || width / records < 3 {
            return Err(format!("colour_map.image must be square and split into {records} × {records} square records of at least 3 texels per side").into());
        }
        let size = width / records;
        let mut ids = Vec::new();
        for z in 0..records {
            for x in 0..records {
                let pixels = image::imageops::crop_imm(&image, x * size, z * size, size, size).to_image();
                let id: AssetId = format!("{stem}.colour-{x}-{z}.ktx2").parse()?;
                let bytes = write_texture(size, pixels.as_raw())?;
                ids.push(id.to_string());
                textures.push((id, bytes));
            }
        }
        Ok(ColourMap {
            patches_per_record: self.patches_per_record,
            records_per_side: records as u16,
            records: ids,
        })
    }
}

impl LightMapSource {
    fn build(&self, bytes: &[u8], stem: &str, side: u32, textures: &mut Textures) -> Result<LightMap> {
        let size = side * u32::from(self.texels_per_cell);
        if size == 0
            || size > texture::MAX_DIMENSION
            || 4 * u64::from(size).pow(2) > texture::MAX_ASSET_BYTES as u64
        {
            return Err("light_map.texels_per_cell produces an unsupported texture size".into());
        }
        let decoder = png(bytes, size)?;
        if decoder.color_type() != ColorType::Rgba8 {
            return Err("light_map.image must be an 8-bit RGBA PNG".into());
        }
        let pixels = DynamicImage::from_decoder(decoder)?.into_rgba8().into_raw();
        let id: AssetId = format!("{stem}.light-map.ktx2").parse()?;
        let light_map = LightMap {
            texture: id.to_string(),
            texels_per_cell: self.texels_per_cell,
            used_texels: self.used_texels,
            darkness: self.darkness,
        };
        textures.push((id, write_texture(size, &pixels)?));
        Ok(light_map)
    }
}

fn write_texture(size: u32, bytes: &[u8]) -> Result<Vec<u8>> {
    Ok(texture::write(&WriteTexture {
        info: TextureInfo {
            width: size,
            height: size,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata {
                orientation: Some("rd"),
                ..Metadata::default()
            },
        },
        supercompression: Supercompression::Zstd,
        levels: &[bytes],
        global_data: &[],
    })?)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use image::ExtendedColorType;

    use super::*;

    const RECIPE: &str = r#"
samples_per_side = 33
cell_size = 2
origin = [10, -20]
layer_blend = "add"
tile_image = "source/tiles.png"
tile_textures = ["tile-a.ktx2", "tile-b.ktx2", ""]

[height]
image = "source/height.png"
range = [-4, 12]

[colour_map]
image = "source/colour.png"
patches_per_record = 2

[light_map]
image = "source/shadow.png"
texels_per_cell = 1
used_texels = 1
darkness = 0.5
"#;

    fn png(folder: &Path, id: &str, side: u32, colour: ExtendedColorType, bytes: &[u8]) {
        image::save_buffer(folder.join(id), bytes, side, side, colour).unwrap();
    }

    fn tiles(folder: &Path, first: [u8; 4]) {
        let mut pixels = [0, 1, 4, 0].repeat(32 * 32);
        pixels[..4].copy_from_slice(&first);
        png(folder, "source/tiles.png", 32, ExtendedColorType::Rgba8, &pixels);
    }

    fn build(folder: &Path) -> Result<(Vec<u8>, Textures)> {
        let sources = Sources::discover(folder, &Limits::default())?;
        let source: AssetId = "terrain/hill.terrain.toml".parse()?;
        sources.build(folder, &source, 1 << 20)
    }

    #[test]
    fn ter_060_recipe_compiles_heights_tiles_colour_records_and_shadow_identically() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        for directory in ["source", "terrain"] {
            fs::create_dir(folder.join(directory)).unwrap();
        }
        fs::write(folder.join("terrain/hill.terrain.toml"), RECIPE).unwrap();
        let mut heights = vec![32768_u16; 33 * 33];
        heights[..3].copy_from_slice(&[0, u16::MAX, 16384]);
        let heights: Vec<_> = heights.into_iter().flat_map(u16::to_ne_bytes).collect();
        png(folder, "source/height.png", 33, ExtendedColorType::L16, &heights);
        // Tile layers in R and G (255 = no tile), orientations in B & 7 and A, the colour-map flag in B & 8.
        tiles(folder, [2, 255, 13, 6]);
        let colour: Vec<_> = (0..8_u8)
            .flat_map(|z| (0..8_u8).flat_map(move |x| [x * 30, z * 30, 7, 255]))
            .collect();
        png(folder, "source/colour.png", 8, ExtendedColorType::Rgba8, &colour);
        png(
            folder,
            "source/shadow.png",
            32,
            ExtendedColorType::Rgba8,
            &[9, 8, 7, 6].repeat(32 * 32),
        );

        let sources = Sources::discover(folder, &Limits::default()).unwrap();
        for image in [
            "source/height.png",
            "source/tiles.png",
            "source/colour.png",
            "source/shadow.png",
        ] {
            assert!(sources.is_image(&image.parse().unwrap()), "{image}");
        }
        let (data, textures) = build(folder).unwrap();
        assert_eq!(build(folder).unwrap(), (data.clone(), textures.clone()));

        let compiled = terrain::read(&data).unwrap();
        assert_eq!(compiled.header.samples_per_side, 33);
        assert_eq!(compiled.header.cell_size, 2.0);
        assert_eq!(compiled.header.origin, [10.0, -20.0]);
        assert_eq!(compiled.header.layer_blend, LayerBlend::Add);
        assert_eq!(compiled.heights.len(), 33 * 33);
        assert_eq!(compiled.heights[..2], [-4.0, 12.0]);
        assert!((compiled.heights[2] - (-4.0 + 16.0 * 16384.0 / 65535.0)).abs() < 1e-5);
        assert_eq!(compiled.cells.len(), 32 * 32);
        assert_eq!(compiled.cells[0].tiles, [2, terrain::NO_TILE]);
        assert_eq!(compiled.cells[0].orientations, [5, 6]);
        assert!(compiled.cells[0].colour_map_cell);
        assert_eq!(compiled.cells[1].tiles, [0, 1]);
        assert_eq!(compiled.cells[1].orientations, [4, 0]);
        assert!(!compiled.cells[1].colour_map_cell);
        assert_eq!(compiled.tiles.unwrap(), ["tile-a.ktx2", "tile-b.ktx2", ""]);

        // 32 cells are 4 patches per side, so two records of two patches each way.
        let map = compiled.colour_map.unwrap();
        assert_eq!((map.patches_per_record, map.records_per_side), (2, 2));
        let records = [
            "terrain/hill.colour-0-0.ktx2",
            "terrain/hill.colour-1-0.ktx2",
            "terrain/hill.colour-0-1.ktx2",
            "terrain/hill.colour-1-1.ktx2",
        ];
        assert_eq!(map.records, records);
        let light_map = compiled.light_map.unwrap();
        assert_eq!(light_map.texture, "terrain/hill.light-map.ktx2");
        assert_eq!((light_map.texels_per_cell, light_map.used_texels), (1, 1));
        assert_eq!(light_map.darkness, 0.5);
        let ids: Vec<_> = textures.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids[..4], records);
        assert_eq!(ids[4], light_map.texture);

        let texels = |index: usize, side: usize| {
            let texture = texture::read(&textures[index].1).unwrap();
            assert_eq!(
                (texture.info().width, texture.info().height),
                (side as u32, side as u32)
            );
            zstd::bulk::decompress(texture.levels()[0].stored_bytes, side * side * 4).unwrap()
        };
        for (index, [x, z]) in [[0, 0], [4, 0], [0, 4], [4, 4]].into_iter().enumerate() {
            assert_eq!(texels(index, 4)[..4], [x * 30, z * 30, 7, 255], "record {index}");
        }
        assert_eq!(texels(4, 32), [9, 8, 7, 6].repeat(32 * 32));

        tiles(folder, [2, 255, 16, 6]);
        let error = build(folder).unwrap_err().to_string();
        assert!(
            error.contains("tile_image requires B in 0..=15 and A in 0..=7"),
            "{error}"
        );
    }
}
