//! The font roles file `profile/ui/fonts.toml` (STR-026, STR-027).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer};

use crate::table::ids::is_valid_asset_id;

pub const ASSET_ID: &str = "profile/ui/fonts.toml";
pub const MAX_BYTES: usize = 1024 * 1024;
/// STR-026: at most 64 roles, names `[a-z][a-z0-9_]*` of at most 32 bytes, at most 8 fallbacks.
const MAX_ROLES: usize = 64;
const MAX_NAME_BYTES: usize = 32;
const MAX_FALLBACKS: usize = 8;
/// The role a name the file does not define falls back to (STR-026, unmapped roles).
pub const DEFAULT_ROLE: &str = "ui";

#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontRoles {
    #[serde(default)]
    pub roles: BTreeMap<String, FontRole>,
}

impl FontRoles {
    /// STR-026 unmapped roles: a role the file does not name uses `ui`; `None` when `ui` is not named either,
    /// in which case the caller uses the release's first font asset with the defaults.
    pub fn role(&self, name: &str) -> Option<&FontRole> {
        self.roles.get(name).or_else(|| self.roles.get(DEFAULT_ROLE))
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct FontRole {
    pub regular: Face,
    pub bold: Option<Face>,
    pub italic: Option<Face>,
    pub bold_italic: Option<Face>,
    /// Role names searched in order for characters this role's faces lack; their faces draw with this role's
    /// size, basis, shaping, mode, outline and shadow.
    #[serde(default)]
    pub fallback: Vec<String>,
    /// Points, 1 to 96 (pixels come from STR-025).
    #[serde(default = "default_size")]
    pub size: f32,
    #[serde(default)]
    pub size_basis: SizeBasis,
    #[serde(default)]
    pub shaping: Shaping,
    #[serde(default)]
    pub clip_to_cell: bool,
    #[serde(default)]
    pub mode: Mode,
    pub outline: Option<Outline>,
    pub shadow: Option<Shadow>,
}

impl<'de> Deserialize<'de> for FontRole {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut fields = toml::Table::deserialize(deserializer)?;
        let line_feed = fields
            .remove("line_feed")
            .map(|value| value.try_into::<LineFeed>())
            .transpose()
            .map_err(|error| serde::de::Error::custom(format!("line_feed: {error}")))?
            .unwrap_or_default();
        let mut role = Self::deserialize(toml::Value::Table(fields)).map_err(serde::de::Error::custom)?;
        role.size_basis = role.size_basis.with_line_feed(line_feed);
        Ok(role)
    }
}

fn default_size() -> f32 {
    10.0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Face {
    pub asset: String,
    pub index: u16,
}

impl<'de> Deserialize<'de> for Face {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WithIndex {
            asset: String,
            #[serde(default)]
            index: u16,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Reference {
            Path(String),
            Indexed(WithIndex),
        }
        Ok(match Reference::deserialize(deserializer)? {
            Reference::Path(asset) => Self { asset, index: 0 },
            Reference::Indexed(WithIndex { asset, index }) => Self { asset, index },
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Smooth,
    Crisp,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeBasis {
    #[default]
    Em,
    Cell,
    #[serde(skip)]
    EmWithSizeFeed,
    #[serde(skip)]
    CellWithSizeFeed,
}

impl SizeBasis {
    pub const fn with_line_feed(self, line_feed: LineFeed) -> Self {
        match (self.is_cell(), line_feed) {
            (false, LineFeed::Cell) => Self::Em,
            (true, LineFeed::Cell) => Self::Cell,
            (false, LineFeed::Size) => Self::EmWithSizeFeed,
            (true, LineFeed::Size) => Self::CellWithSizeFeed,
        }
    }

    pub const fn is_cell(self) -> bool {
        matches!(self, Self::Cell | Self::CellWithSizeFeed)
    }

    pub const fn line_feed(self) -> LineFeed {
        match self {
            Self::Em | Self::Cell => LineFeed::Cell,
            Self::EmWithSizeFeed | Self::CellWithSizeFeed => LineFeed::Size,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineFeed {
    #[default]
    Cell,
    Size,
}

/// STR-025: `full` applies optional font features (kerning, ligatures); `plain` applies none.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shaping {
    #[default]
    Full,
    Plain,
}

/// STR-022 outline: colour as u32 ARGB, width 1 to 4 pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outline {
    pub colour: u32,
    pub width: u8,
}

/// STR-022 shadow: colour as u32 ARGB, offset in pixels, each −8 to 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shadow {
    pub colour: u32,
    pub offset: [i8; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyledFace<'a> {
    pub face: &'a Face,
    pub embolden: bool,
    pub slant: bool,
}

impl FontRole {
    /// STR-027 face choice: the closest supplied face, with any remaining style synthesised.
    pub fn styled_face(&self, bold: bool, italic: bool) -> StyledFace<'_> {
        if bold
            && italic
            && let Some(face) = &self.bold_italic
        {
            return StyledFace {
                face,
                embolden: false,
                slant: false,
            };
        }
        if bold && let Some(face) = &self.bold {
            return StyledFace {
                face,
                embolden: false,
                slant: italic,
            };
        }
        if italic && let Some(face) = &self.italic {
            return StyledFace {
                face,
                embolden: bold,
                slant: false,
            };
        }
        StyledFace {
            face: &self.regular,
            embolden: bold,
            slant: italic,
        }
    }

    pub fn faces(&self) -> impl Iterator<Item = &Face> {
        std::iter::once(&self.regular)
            .chain(self.bold.iter())
            .chain(self.italic.iter())
            .chain(self.bold_italic.iter())
    }
}

/// Every error names the file and the key (ARCH-040).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RoleError {
    #[error("{ASSET_ID}: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("{ASSET_ID}: exceeds {MAX_BYTES} bytes")]
    Size,
    #[error("{ASSET_ID}: more than {MAX_ROLES} roles")]
    Count,
    #[error(
        "{ASSET_ID}: roles.{0}: a role name must match [a-z][a-z0-9_]* and be at most {MAX_NAME_BYTES} bytes"
    )]
    Name(String),
    #[error("{ASSET_ID}: roles.{role}.{key}: {message}")]
    Role {
        role: String,
        key: &'static str,
        message: String,
    },
}

pub fn read(bytes: &[u8]) -> Result<FontRoles, RoleError> {
    if bytes.len() > MAX_BYTES {
        return Err(RoleError::Size);
    }
    let file: FontRoles = toml::from_slice(bytes)?;
    if file.roles.len() > MAX_ROLES {
        return Err(RoleError::Count);
    }
    for (name, role) in &file.roles {
        if !valid_name(name) {
            return Err(RoleError::Name(name.clone()));
        }
        let error = |key, message: String| RoleError::Role {
            role: name.clone(),
            key,
            message,
        };
        if !role.size.is_finite() || !(1.0..=96.0).contains(&role.size) {
            return Err(error("size", format!("{} is outside 1 to 96 points", role.size)));
        }
        for (key, face) in [
            ("regular", Some(&role.regular)),
            ("bold", role.bold.as_ref()),
            ("italic", role.italic.as_ref()),
            ("bold_italic", role.bold_italic.as_ref()),
        ] {
            if let Some(face) = face
                && (!is_valid_asset_id(&face.asset) || u32::from(face.index) >= super::MAX_FACES)
            {
                return Err(error(
                    key,
                    format!("invalid font asset or collection index: {face:?}"),
                ));
            }
        }
        if role.fallback.len() > MAX_FALLBACKS {
            return Err(error(
                "fallback",
                format!("at most {MAX_FALLBACKS} fallback roles"),
            ));
        }
        for fallback in &role.fallback {
            if !file.roles.contains_key(fallback) {
                return Err(error("fallback", format!("names a missing role {fallback:?}")));
            }
        }
        if let Some(outline) = role.outline
            && !(1..=4).contains(&outline.width)
        {
            return Err(error(
                "outline",
                format!("width {} is outside 1 to 4 pixels", outline.width),
            ));
        }
        if let Some(shadow) = role.shadow
            && shadow.offset.iter().any(|value| !(-8..=8).contains(value))
        {
            return Err(error(
                "shadow",
                format!("offset {:?} is outside -8 to 8 pixels", shadow.offset),
            ));
        }
    }
    if let Some(role) = fallback_cycle(&file.roles) {
        return Err(RoleError::Role {
            role,
            key: "fallback",
            message: "fallbacks form a cycle".into(),
        });
    }
    Ok(file)
}

/// Whether a name can identify a font role in fonts.toml.
pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= MAX_NAME_BYTES
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The first role (in name order) from which following fallbacks returns to an already visited role.
fn fallback_cycle(roles: &BTreeMap<String, FontRole>) -> Option<String> {
    fn visit<'a>(
        name: &'a str,
        roles: &'a BTreeMap<String, FontRole>,
        path: &mut BTreeSet<&'a str>,
        done: &mut BTreeSet<&'a str>,
    ) -> bool {
        if done.contains(name) {
            return false;
        }
        if !path.insert(name) {
            return true;
        }
        let cyclic = roles
            .get(name)
            .is_some_and(|role| role.fallback.iter().any(|next| visit(next, roles, path, done)));
        path.remove(name);
        done.insert(name);
        cyclic
    }
    let mut done = BTreeSet::new();
    roles
        .keys()
        .find(|name| visit(name, roles, &mut BTreeSet::new(), &mut done))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec#55's fixture: the A3 template, `ui` falling back to `cjk` (STR-026).
    const TEMPLATE: &[u8] = br#"
        [roles.ui]
        regular = "fonts/notosans/regular.ttf"
        size = 11
        size_basis = "em"
        shaping = "full"
        mode = "smooth"
        fallback = ["cjk"]

        [roles.cjk]
        regular = "fonts/sourcehansanskr/regular.otf"
    "#;

    #[test] // T-STR-07 (STR-026): the spec-shaped template reads, with defaults.
    fn t_str_07_template_reads_with_role_name_fallbacks() {
        let doc = read(TEMPLATE).unwrap();
        let ui = &doc.roles["ui"];
        assert_eq!(ui.size, 11.0);
        assert_eq!(
            (ui.size_basis, ui.shaping, ui.mode),
            (SizeBasis::Em, Shaping::Full, Mode::Smooth)
        );
        assert_eq!(ui.fallback, ["cjk"]);
        let cjk = &doc.roles["cjk"];
        assert_eq!(cjk.size, 10.0);
        assert!(!cjk.clip_to_cell);
        assert_eq!(
            doc.role("chat").unwrap().regular.asset,
            "fonts/notosans/regular.ttf"
        );
        assert!(FontRoles::default().role("chat").is_none());
    }

    #[test] // T-STR-07 (STR-026, STR-027): styles, collection indices, outline and shadow.
    fn t_str_07_styles_outline_and_shadow() {
        let doc = read(
            br#"
            [roles.title]
            regular = "fonts/title.otf"
            bold = { asset = "fonts/collection.ttc", index = 3 }
            size = 33
            size_basis = "cell"
            shaping = "plain"
            clip_to_cell = true
            mode = "crisp"
            outline = { colour = 0xff102030, width = 2 }
            shadow = { colour = 0x80000000, offset = [1, -1] }
        "#,
        )
        .unwrap();
        let title = &doc.roles["title"];
        assert_eq!(
            (title.shaping, title.mode, title.clip_to_cell),
            (Shaping::Plain, Mode::Crisp, true)
        );
        assert_eq!(title.styled_face(true, true).face.index, 3);
        assert!(title.styled_face(true, true).slant);
        assert!(title.styled_face(false, true).slant);
        assert!(title.styled_face(true, false).face.index == 3 && !title.styled_face(true, false).embolden);
        assert_eq!(title.outline.unwrap().colour, 0xff10_2030);
        assert_eq!(title.shadow.unwrap().offset, [1, -1]);
    }

    #[test] // T-STR-07 (STR-026): refusals name the file and key.
    fn t_str_07_refusals() {
        let refuse = |doc: &str, needle: &str| {
            let error = read(doc.as_bytes()).unwrap_err().to_string();
            assert!(error.contains(ASSET_ID), "{error}");
            assert!(error.contains(needle), "{needle:?} not in {error}");
        };
        let ui = "[roles.ui]\nregular = 'fonts/ui.ttf'\n";
        refuse(&format!("{ui}size_px = 11"), "size_px");
        refuse(&format!("{ui}size = 0.5"), "roles.ui.size");
        refuse(&format!("{ui}size = 97"), "roles.ui.size");
        refuse(
            &format!("{ui}fallback = ['fonts/other.ttf']"),
            "roles.ui.fallback",
        );
        refuse(&format!("{ui}fallback = ['missing']"), "missing role");
        refuse(&format!("{ui}fallback = ['ui']"), "cycle");
        refuse(
            &format!(
                "{ui}fallback = ['a']\n[roles.a]\nregular = 'fonts/a.ttf'\nfallback = ['b']\n[roles.b]\nregular = 'fonts/b.ttf'\nfallback = ['a']"
            ),
            "cycle",
        );
        refuse(
            &format!(
                "{ui}fallback = ['a','a','a','a','a','a','a','a','a']\n[roles.a]\nregular = 'fonts/a.ttf'"
            ),
            "at most 8",
        );
        refuse(
            &format!("{ui}outline = {{ colour = 0, width = 5 }}"),
            "roles.ui.outline",
        );
        refuse(
            &format!("{ui}shadow = {{ colour = 0, offset = [9, 0] }}"),
            "roles.ui.shadow",
        );
        refuse(&format!("{ui}shaping = 'fancy'"), "shaping");
        refuse("[roles.Ui]\nregular = 'fonts/ui.ttf'", "roles.Ui");
        refuse("[roles.9ui]\nregular = 'fonts/ui.ttf'", "roles.9ui");
        refuse(
            &format!("[roles.{}]\nregular = 'fonts/ui.ttf'", "a".repeat(33)),
            "at most 32",
        );
        refuse(
            "[roles.ui]\nregular = { asset = '../x', index = 1 }",
            "roles.ui.regular",
        );
        // Chains without a cycle load.
        read(format!("{ui}fallback = ['a']\n[roles.a]\nregular = 'fonts/a.ttf'\nfallback = ['b']\n[roles.b]\nregular = 'fonts/b.ttf'").as_bytes()).unwrap();
    }
}
