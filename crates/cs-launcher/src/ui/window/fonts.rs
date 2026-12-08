use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontRef, ScaleFont, point};
use egui::epaint::text::{
    FallbackRequest, FontInsert, FontProvider, GlyphBitmap, GlyphRasterizer, GlyphRasterizerRequest,
    RasterizedGlyph,
};
use egui::{Color32, ColorImage, Context, FontData, FontDefinitions, FontFamily, Vec2};
use skrifa::MetadataProvider;

const SANS: &[u8] = include_bytes!("../../../fonts/NotoSans.ttf");

pub(super) fn install(ctx: &Context) {
    let mut fonts = FontDefinitions::empty();
    let name = "Noto Sans".to_owned();
    fonts
        .font_data
        .insert(name.clone(), Arc::new(FontData::from_static(SANS)));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, vec![name.clone()]);
    }
    ctx.set_fonts(fonts);
    ctx.add_font_provider(Arc::new(SystemFonts::default()));
    ctx.add_glyph_rasterizer(GlyphRasterizer::new("launcher.replacement", replacement));
}

#[derive(Default)]
struct SystemFonts(OnceLock<fontdb::Database>);

impl FontProvider for SystemFonts {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let character = request.cluster.chars().next()?;
        let db = self.0.get_or_init(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            db
        });
        let preferred = |face: &fontdb::FaceInfo| {
            face.style == fontdb::Style::Normal && face.weight == fontdb::Weight::NORMAL && !face.monospaced
        };
        let mut faces = db
            .faces()
            .filter(|face| preferred(face))
            .chain(db.faces().filter(|face| !preferred(face)));
        faces.find_map(|face| {
            db.with_face_data(face.id, |bytes, index| {
                let font = skrifa::FontRef::from_index(bytes, index).ok()?;
                font.charmap().map(character)?;
                let mut data = FontData::from_owned(bytes.to_vec());
                data.index = index;
                Some(FontInsert {
                    name: format!("system-{}", face.id),
                    data,
                    families: Vec::new(),
                })
            })
            .flatten()
        })
    }
}

fn replacement(request: &GlyphRasterizerRequest<'_>) -> Option<RasterizedGlyph> {
    if request.cluster.chars().next()?.is_whitespace() {
        return None;
    }
    let font = FontRef::try_from_slice(SANS).ok()?;
    let scale = font.as_scaled(request.font_size_px);
    let glyph = scale.scaled_glyph(char::REPLACEMENT_CHARACTER);
    let advance_px = scale.h_advance(glyph.id);
    let outline = font.outline_glyph(glyph)?;
    let bounds = outline.px_bounds();
    let size = [bounds.width() as usize, bounds.height() as usize];
    let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
    outline.draw(|x, y, coverage| {
        if let Some(pixel) = image.pixels.get_mut(y as usize * size[0] + x as usize) {
            *pixel = Color32::from_white_alpha((coverage * 255.0) as u8);
        }
    });
    let origin = point(bounds.min.x, bounds.min.y);
    Some(RasterizedGlyph {
        bitmap: GlyphBitmap {
            image,
            offset_px: Vec2::new(origin.x, origin.y),
            is_color: false,
        },
        advance_px,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_font_covers_three_scripts_and_replacement() {
        let font = skrifa::FontRef::from_index(SANS, 0).unwrap();
        for ch in ['A', 'é', 'Ω', 'Я', char::REPLACEMENT_CHARACTER] {
            assert!(font.charmap().map(ch).is_some(), "{ch}");
        }
        assert!(font.charmap().map('한').is_none());
        let raster = replacement(&GlyphRasterizerRequest {
            cluster: "한",
            family: &FontFamily::Proportional,
            font_size_px: 14.0,
            subpixel_offset_px: 0.0,
        })
        .unwrap();
        assert!(raster.bitmap.image.pixels.iter().any(|pixel| pixel.a() > 0));
    }
}
