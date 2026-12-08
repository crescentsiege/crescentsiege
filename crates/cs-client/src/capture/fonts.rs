//! REF-003 and TST-012 font files for a single comparing run.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use cs_engine::{
    assets::Result,
    capture::model::{self, FontFamily, MAX_CAPTURE_BYTES, TextFace},
    sets::FrontSet,
};
use cs_formats::font::{
    self,
    raster_settings::RasterSettings,
    roles::{DEFAULT_ROLE, Face, FontRole},
};
use cs_pack_core::AssetId;

use crate::front::roles::FrontContent;

#[derive(Debug, thiserror::Error)]
#[error("capture font missing")]
pub(super) struct MissingFont;

struct FontFile {
    id: AssetId,
    bytes: Arc<[u8]>,
}

impl FontFile {
    fn load(dir: &Path, name: &str, style: &str) -> Result<Self> {
        let bytes = read_file(dir, name, 64 * 1024 * 1024)?.ok_or(MissingFont)?;
        font::validate(&bytes).map_err(|error| format!("capture font {name}: {error}"))?;
        Ok(Self {
            id: format!("capture-fonts/{style}.ttf").parse()?,
            bytes: bytes.into(),
        })
    }

    fn face(&self) -> Face {
        Face {
            asset: self.id.as_str().to_owned(),
            index: 0,
        }
    }
}

pub(super) struct FontOverride {
    regular: FontFile,
    bold: FontFile,
    italic: Option<FontFile>,
    bold_italic: Option<FontFile>,
    raster: Option<RasterSettings>,
}

impl FontOverride {
    pub fn load(root: &Path, text_face: Option<&TextFace>) -> Result<Option<Self>> {
        if matches!(text_face, Some(TextFace::Stock(_))) {
            return Ok(None);
        }
        let dir = find_directory(root)?;
        let default;
        let family = match text_face {
            Some(TextFace::Substitute(family)) => family,
            _ => {
                let Some(bytes) = read_file(&dir, "fonts.toml", MAX_CAPTURE_BYTES as u64)? else {
                    return Ok(None);
                };
                default =
                    model::parse_font_manifest(&bytes).map_err(|error| format!("fonts.toml: {error}"))?;
                &default
            }
        };
        Ok(Some(Self::load_family(&dir, family)?))
    }

    fn load_family(dir: &Path, family: &FontFamily) -> Result<Self> {
        read_file(dir, &family.licence, MAX_CAPTURE_BYTES as u64)?.ok_or(MissingFont)?;
        Ok(Self {
            regular: FontFile::load(dir, &family.regular, "regular")?,
            bold: FontFile::load(dir, &family.bold, "bold")?,
            italic: family
                .italic
                .as_deref()
                .map(|name| FontFile::load(dir, name, "italic"))
                .transpose()?,
            bold_italic: family
                .bold_italic
                .as_deref()
                .map(|name| FontFile::load(dir, name, "bold-italic"))
                .transpose()?,
            raster: family.raster.clone(),
        })
    }

    pub fn apply(&self, content: &mut FrontContent) {
        let roles = &mut content.font_roles.roles;
        // Keep the profiled coverage of the fallback chain for characters the
        // capture family cannot draw. Direct lookups still use the capture faces.
        let mut fallback_roles: std::collections::BTreeMap<_, _> = roles
            .values()
            .flat_map(|role| &role.fallback)
            .filter_map(|name| roles.get(name).map(|role| (fallback_role(name), role.clone())))
            .collect();
        roles.entry(DEFAULT_ROLE.to_owned()).or_insert_with(|| FontRole {
            regular: self.regular.face(),
            bold: None,
            italic: None,
            bold_italic: None,
            fallback: Vec::new(),
            size: 10.0,
            size_basis: Default::default(),
            shaping: Default::default(),
            clip_to_cell: false,
            mode: Default::default(),
            outline: None,
            shadow: None,
        });
        for role in roles.values_mut() {
            role.regular = self.regular.face();
            role.bold = Some(self.bold.face());
            role.italic = self.italic.as_ref().map(FontFile::face);
            role.bold_italic = self.bold_italic.as_ref().map(FontFile::face);
        }
        for role in roles.values_mut().chain(fallback_roles.values_mut()) {
            for name in &mut role.fallback {
                *name = fallback_role(name);
            }
        }
        roles.extend(fallback_roles);
        content.default_face = None;
        content.capture_raster = self.raster.clone();
        for file in [&self.regular, &self.bold]
            .into_iter()
            .chain(self.italic.iter())
            .chain(self.bold_italic.iter())
        {
            content
                .fonts
                .hold(FrontSet::FrontEnd, file.id.clone(), Arc::clone(&file.bytes));
        }
    }
}

fn fallback_role(name: &str) -> String {
    // A slash cannot appear in a name from the font roles file.
    format!("capture-fallback/{name}")
}

fn find_directory(root: &Path) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    for parent in root.ancestors() {
        let dir = parent.join("fonts");
        match fs::symlink_metadata(&dir) {
            Ok(_) => {
                let canonical = dir.canonicalize()?;
                if !canonical.starts_with(parent) || !canonical.is_dir() {
                    return Err("capture fonts/ must be a directory inside the reference repository".into());
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(root.join("fonts"))
}

fn read_file(dir: &Path, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
    let path = match dir.join(name).canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !path.starts_with(dir) || !path.is_file() {
        return Err(format!("capture font file {name:?} must be a file inside fonts/").into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("capture font file {name:?} exceeds {limit} bytes").into());
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::content::Content;
    use cs_formats::layout::Font;
    use cs_testdata::front::captures;
    use cs_ui::text::TextEngine;

    #[test]
    fn t_ref_01_tst_012_replaces_styles_in_every_role_and_preserves_settings() {
        let temp = tempfile::tempdir().unwrap();
        let content_path = temp.path().join("content");
        let references = temp.path().join("references");
        captures::write_text_content(&content_path, false).unwrap();
        captures::write_capture_fonts(&references).unwrap();
        let source = Content::open(&content_path).unwrap();
        let mut content = FrontContent::load(source.profile().unwrap(), source.as_ref()).unwrap();
        let configured = toml::from_str::<FontRole>(
            r#"regular = "fonts/profile.ttf"
bold = "fonts/profile.ttf"
italic = "fonts/profile.ttf"
bold_italic = "fonts/profile.ttf"
size = 22
size_basis = "cell"
shaping = "plain"
clip_to_cell = true
mode = "crisp"
outline = { colour = 0xff00ffff, width = 1 }
shadow = { colour = 0xffff00ff, offset = [2, 2] }
fallback = ["ui"]"#,
        )
        .unwrap();
        content
            .font_roles
            .roles
            .insert("fixture".into(), configured.clone());

        let override_fonts = FontOverride::load(&references, None).unwrap().unwrap();
        override_fonts.apply(&mut content);
        let replaced = content.font_roles.role("fixture").unwrap();
        assert_eq!(
            replaced,
            &FontRole {
                regular: override_fonts.regular.face(),
                bold: Some(override_fonts.bold.face()),
                italic: None,
                bold_italic: None,
                fallback: vec![fallback_role("ui")],
                ..configured
            }
        );
        assert_eq!(content.font_roles.role("ui").unwrap().regular, replaced.regular);
        let styled = replaced.styled_face(true, true);
        assert_eq!(styled.face, &override_fonts.bold.face());
        assert!(!styled.embolden && styled.slant);

        let font_manifest = format!(
            "{}italic = 'Regular.ttf'\nbold_italic = 'Bold.ttf'",
            captures::FONT_MANIFEST
        );
        fs::write(references.join("fonts/fonts.toml"), font_manifest).unwrap();
        let mut content = FrontContent::load(source.profile().unwrap(), source.as_ref()).unwrap();
        content.font_roles.roles.insert("fixture".into(), configured);
        FontOverride::load(&references, None)
            .unwrap()
            .unwrap()
            .apply(&mut content);
        let styled = content
            .font_roles
            .role("fixture")
            .unwrap()
            .styled_face(true, true);
        assert_eq!(styled.face.asset, "capture-fonts/bold-italic.ttf");
        assert!(!styled.embolden && !styled.slant);
    }

    #[test]
    fn t_ref_01_t_str_07_capture_glyphs_win_for_every_style_and_fallback_role() {
        let temp = tempfile::tempdir().unwrap();
        let content_path = temp.path().join("content");
        let references = temp.path().join("references");
        captures::write_capture_glyph_content(&content_path, &references).unwrap();
        let source = Content::open(&content_path).unwrap();
        let mut content = FrontContent::load(source.profile().unwrap(), source.as_ref()).unwrap();
        FontOverride::load(&references, None)
            .unwrap()
            .unwrap()
            .apply(&mut content);
        let text = TextEngine::new(content.font_roles, |id| {
            content.fonts.get(FrontSet::FrontEnd, &id.parse().ok()?).cloned()
        })
        .unwrap();

        let latin = "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz.";
        for role in ["ui", "fixture", "coverage", "unmapped"] {
            for (bold, italic) in [(false, false), (false, true), (true, false), (true, true)] {
                let font = Font {
                    role: role.into(),
                    size: 12.0,
                    bold,
                    italic,
                };
                let line = text.shape_line(&font, 1.0, latin).unwrap();
                let expected = latin.chars().map(|ch| match ch {
                    ' ' => 6,
                    'Z' => 2, // Only the capture bold face covers Z.
                    _ => {
                        if bold {
                            2
                        } else {
                            1
                        }
                    }
                });
                assert!(line.glyphs.iter().map(|glyph| glyph.glyph_id).eq(expected));
            }
        }
        let font = Font {
            role: "ui".into(),
            size: 12.0,
            bold: true,
            italic: true,
        };
        let mixed = text.shape_line(&font, 1.0, "A한.").unwrap();
        assert!(mixed.glyphs.iter().map(|glyph| glyph.glyph_id).eq([2, 3, 2]));
    }

    #[cfg(unix)]
    #[test]
    fn t_ref_01_ref_003_refuses_a_font_symlink_outside_fonts() {
        let temp = tempfile::tempdir().unwrap();
        captures::write_capture_fonts(temp.path()).unwrap();
        let regular = temp.path().join("fonts/Regular.ttf");
        let outside = temp.path().join("outside.ttf");
        fs::rename(&regular, &outside).unwrap();
        std::os::unix::fs::symlink(outside, regular).unwrap();
        let loaded = FontOverride::load(temp.path(), None);
        let Err(error) = loaded else {
            panic!("outside font was accepted");
        };
        assert!(error.to_string().contains("must be a file inside fonts/"));
    }
}
