//! Loaded OpenType faces, role fallback and pixel metrics (STR-025 to STR-027).

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    sync::Arc,
};

use cs_formats::{
    font::roles::{DEFAULT_ROLE, Face, FontRole, FontRoles, LineFeed, SizeBasis, StyledFace},
    layout::Font,
};
use harfrust::ShaperData;
use read_fonts::{FontRef, TableProvider};
use skrifa::MetadataProvider;

use super::TextError;

pub(super) struct Fonts {
    roles: FontRoles,
    default_role: Option<FontRole>,
    ids: BTreeMap<String, BTreeMap<u16, usize>>,
    faces: Vec<FontFace>,
}

impl fmt::Debug for Fonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fonts")
            .field("roles", &self.roles.roles.keys().collect::<Vec<_>>())
            .field("faces", &self.ids.keys().collect::<Vec<_>>())
            .finish()
    }
}

pub(super) struct FontFace {
    bytes: Arc<[u8]>,
    index: u32,
    pub shaper: ShaperData,
    units_per_em: f64,
    win_ascent: f64,
    win_descent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Selection {
    pub face: usize,
    pub embolden: bool,
    pub slant: bool,
}

pub(super) struct FontLayout<'a> {
    pub role: &'a FontRole,
    pub chain: Vec<Selection>,
    pub pixels: f64,
    pub cell: CellMetrics,
}

impl FontLayout<'_> {
    pub fn line_feed_height(&self) -> f64 {
        match self.role.size_basis.line_feed() {
            LineFeed::Cell => self.cell.height(),
            LineFeed::Size => self.pixels,
        }
    }
}

pub(super) struct CellMetrics {
    pub ascent: f64,
    pub descent: f64,
}

impl CellMetrics {
    pub fn height(&self) -> f64 {
        self.ascent + self.descent
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Scale {
    pixels: f64,
    units: f64,
}

impl Scale {
    pub fn pixels(self, units: f64) -> f64 {
        units * self.pixels / self.units
    }

    pub fn v40_x_scale(self) -> i128 {
        let units_per_em = self.units as i128;
        let numerator = (self.pixels as i128) * 64 * 65536;
        // FT_DivFix rounds the positive 16.16 quotient to nearest.
        (numerator + units_per_em / 2) / units_per_em
    }
}

impl Fonts {
    pub fn load(
        roles: FontRoles,
        first_font: Option<&str>,
        mut resolve: impl FnMut(&str) -> Option<Arc<[u8]>>,
    ) -> Result<Self, TextError> {
        let default_role = if roles.role(DEFAULT_ROLE).is_none() {
            first_font.map(|asset| FontRole {
                regular: Face {
                    asset: asset.to_owned(),
                    index: 0,
                },
                bold: None,
                italic: None,
                bold_italic: None,
                fallback: Vec::new(),
                size: 10.0,
                size_basis: SizeBasis::default(),
                shaping: Default::default(),
                clip_to_cell: false,
                mode: Default::default(),
                outline: None,
                shadow: None,
            })
        } else {
            None
        };
        let mut assets = BTreeMap::new();
        let mut ids: BTreeMap<String, BTreeMap<u16, usize>> = BTreeMap::new();
        let mut faces = Vec::new();
        for role in roles.roles.values().chain(default_role.iter()) {
            for face in role.faces() {
                let indices = ids.entry(face.asset.clone()).or_default();
                if let std::collections::btree_map::Entry::Vacant(entry) = indices.entry(face.index) {
                    let bytes = match assets.entry(face.asset.clone()) {
                        std::collections::btree_map::Entry::Occupied(asset) => asset.into_mut(),
                        std::collections::btree_map::Entry::Vacant(asset) => {
                            let bytes = resolve(&face.asset)
                                .ok_or_else(|| TextError::MissingAsset(face.asset.clone()))?;
                            asset.insert(bytes)
                        }
                    };
                    let index = faces.len();
                    faces.push(FontFace::load(Arc::clone(bytes), face)?);
                    entry.insert(index);
                }
            }
        }
        Ok(Self {
            roles,
            default_role,
            ids,
            faces,
        })
    }

    pub fn face(&self, index: usize) -> Option<&FontFace> {
        self.faces.get(index)
    }

    fn role(&self, name: &str) -> Option<&FontRole> {
        self.roles.role(name).or(self.default_role.as_ref())
    }

    pub fn layout(&self, font: &Font, scale: f32) -> Result<Option<FontLayout<'_>>, TextError> {
        self.role(&font.role)
            .map(|role| self.layout_at(role, font.size, scale, font.bold, font.italic))
            .transpose()
    }

    pub fn role_layout(&self, name: &str, scale: f32) -> Result<Option<FontLayout<'_>>, TextError> {
        self.role(name)
            .map(|role| self.layout_at(role, role.size, scale, false, false))
            .transpose()
    }

    fn layout_at<'a>(
        &'a self,
        role: &'a FontRole,
        points: f32,
        ui_scale: f32,
        bold: bool,
        italic: bool,
    ) -> Result<FontLayout<'a>, TextError> {
        if !points.is_finite() || points <= 0.0 || !ui_scale.is_finite() || ui_scale <= 0.0 {
            return Err(TextError::InvalidSize);
        }
        let pixels = (f64::from(points) * 96.0 / 72.0 * f64::from(ui_scale))
            .round()
            .max(1.0);
        if pixels > f64::from(i32::MAX) {
            return Err(TextError::InvalidSize);
        }

        let primary = self.select(role.styled_face(bold, italic))?;
        let face = self.face(primary.face).ok_or(TextError::InvalidSize)?;
        let cell = face.cell_metrics(role.size_basis, pixels);
        let mut chain = vec![primary];
        self.add_role_faces(&mut chain, role, bold, italic)?;
        let mut queue: VecDeque<_> = role.fallback.iter().collect();
        let mut visited = BTreeSet::new();
        while let Some(name) = queue.pop_front() {
            if visited.insert(name)
                && let Some(fallback) = self.roles.roles.get(name)
            {
                self.add_role_faces(&mut chain, fallback, bold, italic)?;
                queue.extend(&fallback.fallback);
            }
        }
        Ok(FontLayout {
            role,
            chain,
            pixels,
            cell,
        })
    }

    fn add_role_faces(
        &self,
        chain: &mut Vec<Selection>,
        role: &FontRole,
        bold: bool,
        italic: bool,
    ) -> Result<(), TextError> {
        let primary = role.styled_face(bold, italic);
        let alternates = [
            (role.bold.as_ref().filter(|_| bold), false, italic),
            (role.italic.as_ref().filter(|_| italic), bold, false),
            (Some(&role.regular), bold, italic),
            (role.bold.as_ref(), false, italic),
            (role.italic.as_ref(), bold, false),
            (role.bold_italic.as_ref(), false, false),
        ];
        let faces =
            std::iter::once(primary).chain(alternates.into_iter().filter_map(|(face, embolden, slant)| {
                face.map(|face| StyledFace {
                    face,
                    embolden,
                    slant,
                })
            }));
        for face in faces {
            let selection = self.select(face)?;
            if !chain.iter().any(|existing| existing.face == selection.face) {
                chain.push(selection);
            }
        }
        Ok(())
    }

    fn select(&self, styled: StyledFace<'_>) -> Result<Selection, TextError> {
        let face = styled.face;
        let index = self
            .ids
            .get(&face.asset)
            .and_then(|indices| indices.get(&face.index))
            .ok_or_else(|| TextError::InvalidFace(face.clone()))?;
        Ok(Selection {
            face: *index,
            embolden: styled.embolden,
            slant: styled.slant,
        })
    }
}

impl FontFace {
    fn load(bytes: Arc<[u8]>, reference: &Face) -> Result<Self, TextError> {
        let invalid = || TextError::InvalidFace(reference.clone());
        let index = u32::from(reference.index);
        let font = FontRef::from_index(&bytes, index).map_err(|_| invalid())?;
        let units_per_em = f64::from(font.head().map_err(|_| invalid())?.units_per_em());
        let hhea = font.hhea().map_err(|_| invalid())?;
        let horizontal_metrics = hhea.number_of_h_metrics();
        if !(16.0..=16_384.0).contains(&units_per_em)
            || horizontal_metrics == 0
            || horizontal_metrics > font.maxp().map_err(|_| invalid())?.num_glyphs()
            || font.hmtx().is_err()
            || font.cmap().is_err()
            || font.outline_glyphs().format().is_none()
        {
            return Err(invalid());
        }
        let (win_ascent, win_descent) = font
            .os2()
            .ok()
            .map(|os2| (f64::from(os2.us_win_ascent()), f64::from(os2.us_win_descent())))
            .filter(|&(ascent, descent)| ascent != 0.0 || descent != 0.0)
            .unwrap_or((
                f64::from(hhea.ascender().to_i16()),
                -f64::from(hhea.descender().to_i16()),
            ));
        if win_ascent + win_descent <= 0.0 {
            return Err(invalid());
        }
        Ok(Self {
            shaper: ShaperData::new(&font),
            bytes,
            index,
            units_per_em,
            win_ascent,
            win_descent,
        })
    }

    pub fn open(&self) -> Result<FontRef<'_>, TextError> {
        FontRef::from_index(&self.bytes, self.index).map_err(|_| TextError::InvalidSize)
    }

    pub fn scale(&self, basis: SizeBasis, pixels: f64) -> Scale {
        scale(
            self.units_per_em,
            self.win_ascent,
            self.win_descent,
            basis,
            pixels,
        )
    }

    pub fn bold_width(&self, scale: Scale) -> u32 {
        (scale.pixels(self.units_per_em) / 24.0).round().max(1.0) as u32
    }

    fn cell_metrics(&self, basis: SizeBasis, pixels: f64) -> CellMetrics {
        cell_metrics(
            self.units_per_em,
            self.win_ascent,
            self.win_descent,
            basis,
            pixels,
        )
    }
}

/// STR-025: A = round(winAscent × s), D = round(winDescent × s). Under `cell` the cell never measures taller than
/// P: when A + D > P, D = P − A (Q-1637). The glyph scale is unchanged.
fn cell_metrics(
    units_per_em: f64,
    win_ascent: f64,
    win_descent: f64,
    basis: SizeBasis,
    pixels: f64,
) -> CellMetrics {
    let scale = scale(units_per_em, win_ascent, win_descent, basis, pixels);
    let ascent = scale.pixels(win_ascent).round();
    let mut descent = scale.pixels(win_descent).round();
    if basis.is_cell() && ascent + descent > pixels {
        descent = (pixels - ascent).max(0.0);
    }
    CellMetrics { ascent, descent }
}

/// STR-025's scale: P is the em height under `em`; under `cell` the em is P × U / (winAscent + winDescent), rounded.
fn scale(units_per_em: f64, win_ascent: f64, win_descent: f64, basis: SizeBasis, pixels: f64) -> Scale {
    let pixels = if basis.is_cell() {
        (pixels * units_per_em / (win_ascent + win_descent)).round()
    } else {
        pixels
    };
    Scale {
        pixels,
        units: units_per_em,
    }
}

#[cfg(test)]
mod tests {
    use super::{SizeBasis, cell_metrics};

    fn cell(win_ascent: f64, win_descent: f64, basis: SizeBasis, pixels: f64) -> (f64, f64, f64) {
        let metrics = cell_metrics(2048.0, win_ascent, win_descent, basis, pixels);
        (metrics.ascent, metrics.descent, metrics.height())
    }

    // STR-025 (Q-1637): under `cell` the measured cell never exceeds P. For a 2048-unit face with 1854 + 434, P 13
    // gives A 11, D 2 and C 13 (it was 14); P 11, 12, 15 and 16 are unchanged, and so is the 1901 + 483 example.
    #[test]
    fn str_025_a_cell_never_measures_taller_than_its_pixel_size() {
        assert_eq!(cell(1854.0, 434.0, SizeBasis::Cell, 13.0), (11.0, 2.0, 13.0));
        for (pixels, height) in [(11.0, 11.0), (12.0, 12.0), (15.0, 15.0), (16.0, 16.0)] {
            assert_eq!(
                cell(1854.0, 434.0, SizeBasis::Cell, pixels).2,
                height,
                "P {pixels}"
            );
        }
        assert_eq!(cell(1901.0, 483.0, SizeBasis::Cell, 11.0).2, 10.0);
        assert_eq!(cell(1901.0, 483.0, SizeBasis::Cell, 12.0).2, 11.0);
        for basis in [SizeBasis::Cell, SizeBasis::CellWithSizeFeed] {
            for pixels in 1..=96 {
                let pixels = f64::from(pixels);
                assert!(cell(1854.0, 434.0, basis, pixels).2 <= pixels, "P {pixels}");
            }
        }
        // Under `em`, P is the em height and the cell is taller, as before.
        assert_eq!(cell(1854.0, 434.0, SizeBasis::Em, 13.0), (12.0, 3.0, 15.0));
    }
}
