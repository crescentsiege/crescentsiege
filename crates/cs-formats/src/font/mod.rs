//! OpenType font assets and role configuration (STR-020, STR-022).

use std::collections::BTreeSet;

use read_fonts::{FileRef, FontRef, ReadError, TableProvider, types::Tag};

pub mod raster_settings;
pub mod roles;

/// Package format version for unwrapped TrueType and OpenType font assets (STR-020, PKG-091).
pub const FORMAT_VERSION: u32 = 1;

pub const MAX_FACES: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontInfo {
    pub faces: u32,
    pub collection: bool,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FontError {
    #[error("invalid OpenType file: {0}")]
    File(ReadError),
    #[error("font collection has {0} faces; expected 1 to {MAX_FACES}")]
    Count(u32),
    #[error("invalid font face {index}: {source}")]
    Face { index: u32, source: ReadError },
}

/// Open and validate every face in a standalone font or collection.
pub fn validate(bytes: &[u8]) -> Result<FontInfo, FontError> {
    let file = FileRef::new(bytes).map_err(FontError::File)?;
    let info = match &file {
        FileRef::Font(_) => FontInfo {
            faces: 1,
            collection: false,
        },
        FileRef::Collection(faces) => FontInfo {
            faces: faces.len(),
            collection: true,
        },
    };
    if !(1..=MAX_FACES).contains(&info.faces) {
        return Err(FontError::Count(info.faces));
    }
    for (index, face) in file.fonts().enumerate() {
        face.and_then(validate_face).map_err(|source| FontError::Face {
            index: index as u32,
            source,
        })?;
    }
    Ok(info)
}

fn validate_face(face: FontRef<'_>) -> Result<(), ReadError> {
    let mut tags = BTreeSet::new();
    for record in face.table_directory().table_records() {
        let tag = record.tag.get();
        if !tags.insert(tag) || record.offset() == 0 {
            return Err(ReadError::MalformedData(
                "duplicate table tag or null table offset",
            ));
        }
        let start = record.offset() as usize;
        if start
            .checked_add(record.length() as usize)
            .is_none_or(|end| end > face.data().len())
        {
            return Err(ReadError::OutOfBounds);
        }
    }

    let head = face.head()?;
    if head.magic_number() != 0x5F0F_3CF5 || !(16..=16_384).contains(&head.units_per_em()) {
        return Err(ReadError::MalformedData("invalid head magic or units per em"));
    }
    let glyphs = face.maxp()?.num_glyphs();
    let metrics = face.hhea()?.number_of_h_metrics();
    if metrics == 0 || metrics > glyphs {
        return Err(ReadError::MalformedData(
            "invalid glyph or horizontal metric count",
        ));
    }
    face.hmtx()?;
    face.name()?;
    face.post()?;
    let cmap = face.cmap()?;
    if cmap.encoding_records().is_empty() {
        return Err(ReadError::MalformedData("missing cmap encoding"));
    }
    for encoding in cmap.encoding_records() {
        encoding.subtable(cmap.offset_data())?;
    }

    if tags.contains(&Tag::new(b"glyf")) {
        let long = match head.index_to_loc_format() {
            0 => false,
            1 => true,
            _ => return Err(ReadError::MalformedData("invalid loca offset format")),
        };
        let loca = face.loca(long)?;
        let glyf = face.glyf()?;
        if loca.len() != usize::from(glyphs)
            || !loca.all_offsets_are_ascending()
            || loca
                .get_raw(usize::from(glyphs))
                .is_none_or(|offset| offset as usize > glyf.offset_data().len())
        {
            return Err(ReadError::MalformedData("invalid glyph offsets"));
        }
    } else if tags.contains(&Tag::new(b"CFF ")) {
        face.cff()?;
    } else if tags.contains(&Tag::new(b"CFF2")) {
        face.cff2()?;
    } else {
        return Err(ReadError::MalformedData("missing TrueType or CFF outlines"));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
