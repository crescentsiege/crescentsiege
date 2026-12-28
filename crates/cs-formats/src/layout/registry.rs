//! Window registry schema and validation (LAY-040, LAY-041).

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::table::ids::is_valid_asset_id;

use super::{Layout, LayoutNode, Rect, WindowStyle};

/// Asset ID of the optional window registry in a profile.
pub const ASSET_ID: &str = "profile/ui/windows.toml";

/// Windows keyed by the names used by engine behaviour and scripts.
pub type WindowRegistry = BTreeMap<String, Window>;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// A missing layout represents an empty window (GST-010, MAP-126).
    pub layout: Option<WindowLayout>,
    #[serde(default)]
    pub place: Placement,
    pub centre_on: Option<String>,
    /// Centre by halves, W ÷ 2 − w ÷ 2, instead of (W − w) ÷ 2 (LAY-041, Q-2205). Only with `centre` or
    /// `centre_on_show` placement.
    #[serde(default)]
    pub centre_halves: bool,
    #[serde(default)]
    pub styles: Vec<WindowStyle>,
    #[serde(default)]
    pub save_position: bool,
    pub slide: Option<Slide>,
    #[serde(default)]
    pub template: bool,
    /// A control path (GST-012 syntax) of a push button that does what Escape does with this window in front
    /// (LAY-040, INP-025, Q-2471), also where the window ignores Escape. Optional; none by default.
    #[serde(default)]
    pub close_button: Option<String>,
    /// Which way-in route `check-content` checks the window by (LAY-040, TST-041, Q-2196): an
    /// older client's own front-end window registered by MAP-198A says [`WindowForm::Older`].
    /// No effect on drawing or behaviour.
    #[serde(default)]
    pub form: WindowForm,
}

/// A registry entry's `form` (LAY-040, Q-2196).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowForm {
    /// The default: the window's roles are checked as they are.
    #[default]
    Current,
    /// An older client's own front-end window, checked by TST-041's older route.
    Older,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum WindowLayout {
    Shared(String),
    /// Keys are canonical unsigned decimal nation IDs, validated by [`read`].
    ByNation(BTreeMap<String, String>),
}

impl WindowLayout {
    /// The shared asset or the asset for the given nation.
    #[must_use]
    pub fn for_nation(&self, nation: u32) -> Option<&str> {
        match self {
            Self::Shared(id) => Some(id),
            Self::ByNation(nations) => nations.get(&nation.to_string()).map(String::as_str),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "PlacementField")]
pub enum Placement {
    #[default]
    File,
    Centre {
        offset: [i32; 2],
    },
    CentreOnShow {
        offset: [i32; 2],
    },
    Anchor(Anchor),
    FullViewport,
    Scaled(Scaled),
    ByWidth(Vec<WidthVariant>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PlacementField {
    Simple(SimplePlacement),
    Detailed(DetailedPlacement),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SimplePlacement {
    File,
    Centre,
    CentreOnShow,
    FullViewport,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum DetailedPlacement {
    Centre(Centre),
    CentreOnShow(Centre),
    Anchor(Anchor),
    Scaled(Scaled),
    ByWidth(Vec<WidthVariant>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scaled {
    #[serde(default)]
    pub fonts: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Centre {
    #[serde(default)]
    offset: [i32; 2],
}

impl From<PlacementField> for Placement {
    fn from(place: PlacementField) -> Self {
        match place {
            PlacementField::Simple(SimplePlacement::File) => Self::File,
            PlacementField::Simple(SimplePlacement::FullViewport) => Self::FullViewport,
            PlacementField::Simple(SimplePlacement::Centre) => Self::Centre { offset: [0, 0] },
            PlacementField::Simple(SimplePlacement::CentreOnShow) => Self::CentreOnShow { offset: [0, 0] },
            PlacementField::Detailed(DetailedPlacement::Centre(centre)) => Self::Centre {
                offset: centre.offset,
            },
            PlacementField::Detailed(DetailedPlacement::CentreOnShow(centre)) => Self::CentreOnShow {
                offset: centre.offset,
            },
            PlacementField::Detailed(DetailedPlacement::Anchor(anchor)) => Self::Anchor(anchor),
            PlacementField::Detailed(DetailedPlacement::Scaled(scaled)) => Self::Scaled(scaled),
            PlacementField::Detailed(DetailedPlacement::ByWidth(variants)) => Self::ByWidth(variants),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub edge: AnchorEdge,
    #[serde(default)]
    pub offset: [i32; 2],
    pub after: Option<String>,
    /// LAY-040 (Q-2400): a control path in the `after` window whose rectangle is placed against instead of the
    /// window's; a control the layout lacks falls back to the window (the placing code warns once).
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnchorEdge {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidthVariant {
    pub min_width: u32,
    pub layout: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slide {
    pub from: SlideEdge,
    pub speed: f32,
    pub speed_out: Option<f32>,
    pub min_step: f32,
}

impl Slide {
    /// Outgoing speed after applying the LAY-040 default.
    #[must_use]
    pub fn out_speed(self) -> f32 {
        self.speed_out.unwrap_or(self.speed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlideEdge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{0}")]
    Toml(#[from] toml::de::Error),
    #[error("window {window:?}: {message}")]
    Invalid { window: String, message: String },
}

/// Read and validate the registry. Window names are the document's top-level table keys.
pub fn read(bytes: &[u8]) -> Result<WindowRegistry, Error> {
    let windows = toml::from_slice(bytes)?;
    validate(&windows)?;
    Ok(windows)
}

/// The registry's window names in the order the document first names them (UIS-026, Q-1778). [`read`] keys
/// windows by name; this keeps the file order a restore follows.
pub fn file_order(bytes: &[u8]) -> Result<Vec<String>, Error> {
    let windows: BTreeMap<toml::Spanned<String>, serde::de::IgnoredAny> = toml::from_slice(bytes)?;
    let mut names: Vec<_> = windows.into_keys().collect();
    names.sort_by_key(|name| name.span().start);
    Ok(names.into_iter().map(toml::Spanned::into_inner).collect())
}

/// Read a complete package's registry and resolve centring controls in every referenced layout.
pub fn read_with_layouts(
    bytes: &[u8],
    mut load: impl FnMut(&str) -> Result<Layout, String>,
) -> Result<WindowRegistry, Error> {
    let windows = read(bytes)?;
    for (name, window) in &windows {
        let Some(path) = &window.centre_on else { continue };
        let assets: Vec<_> = match &window.layout {
            Some(WindowLayout::Shared(id)) => vec![id],
            Some(WindowLayout::ByNation(nations)) => nations.values().collect(),
            None => Vec::new(),
        };
        for asset in assets {
            let layout =
                load(asset).map_err(|error| invalid(name, format_args!("centre_on: {asset:?}: {error}")))?;
            if control_rect(&layout.root, path).is_none() {
                return Err(invalid(
                    name,
                    format_args!("centre_on: control {path:?} not found in {asset:?}"),
                ));
            }
        }
    }
    Ok(windows)
}

/// Resolve a GST-012 path and return its rectangle in layout coordinates.
#[must_use]
pub fn control_rect(mut node: &LayoutNode, path: &str) -> Option<Rect> {
    let mut rect = node.rect;
    if !path.is_empty() {
        for id in path.split('/') {
            node = node.find_child(id)?;
            let [x, y, _, _] = rect;
            let [l, t, r, b] = node.rect;
            rect = [
                x.saturating_add(l),
                y.saturating_add(t),
                x.saturating_add(r),
                y.saturating_add(b),
            ];
        }
    }
    Some(rect)
}

/// Validate a registry assembled in memory.
pub fn validate(windows: &WindowRegistry) -> Result<(), Error> {
    for (name, window) in windows {
        if name.trim().is_empty() {
            return Err(invalid(name, "expected a nonempty window name"));
        }
        if let Some(layout) = &window.layout {
            match layout {
                WindowLayout::Shared(id) => asset_id(name, "layout", id)?,
                WindowLayout::ByNation(nations) => {
                    for (nation, id) in nations {
                        if !nation.parse::<u32>().is_ok_and(|id| id.to_string() == *nation) {
                            return Err(invalid(
                                name,
                                format_args!("layout: invalid nation ID {nation:?}"),
                            ));
                        }
                        asset_id(name, "layout", id)?;
                    }
                }
            }
        }
        if let Placement::ByWidth(variants) = &window.place {
            if variants.is_empty() {
                return Err(invalid(name, "place.by_width: expected at least one variant"));
            }
            let mut widths = BTreeSet::new();
            for variant in variants {
                if !widths.insert(variant.min_width) {
                    return Err(invalid(
                        name,
                        format_args!("place.by_width: duplicate min_width {}", variant.min_width),
                    ));
                }
                asset_id(name, "place.by_width.layout", &variant.layout)?;
            }
        }
        let centred = matches!(
            window.place,
            Placement::Centre { .. } | Placement::CentreOnShow { .. }
        );
        if window.centre_halves && !centred {
            return Err(invalid(
                name,
                "centre_halves requires centre or centre_on_show placement",
            ));
        }
        if let Some(path) = &window.centre_on {
            if !centred {
                return Err(invalid(
                    name,
                    "centre_on requires centre or centre_on_show placement",
                ));
            }
            if match &window.layout {
                None => true,
                Some(WindowLayout::ByNation(nations)) => nations.is_empty(),
                Some(WindowLayout::Shared(_)) => false,
            } {
                return Err(invalid(name, "centre_on requires a layout"));
            }
            if !path.is_empty()
                && path
                    .split('/')
                    .any(|id| id.is_empty() || id.chars().any(char::is_control))
            {
                return Err(invalid(name, "centre_on: invalid control path"));
            }
        }
        if let Placement::Anchor(anchor) = &window.place
            && let Some(path) = &anchor.to
        {
            if anchor.after.is_none() {
                return Err(invalid(name, "place.anchor.to: requires after"));
            }
            if path.is_empty()
                || path
                    .split('/')
                    .any(|id| id.is_empty() || id.chars().any(char::is_control))
            {
                return Err(invalid(name, "place.anchor.to: invalid control path"));
            }
        }
        if let Some(slide) = window.slide {
            if [slide.speed, slide.out_speed()]
                .into_iter()
                .any(|speed| !speed.is_finite() || speed <= 0.0)
            {
                return Err(invalid(name, "slide: speeds must be finite and positive"));
            }
            if !slide.min_step.is_finite() || slide.min_step < 0.0 {
                return Err(invalid(
                    name,
                    "slide.min_step: expected a finite nonnegative distance",
                ));
            }
        }
    }
    validate_anchors(windows)
}

fn validate_anchors(windows: &WindowRegistry) -> Result<(), Error> {
    let mut resolved = BTreeSet::new();
    for name in windows.keys() {
        let mut chain = BTreeSet::new();
        let mut current = name.as_str();
        while !resolved.contains(current) {
            if !chain.insert(current) {
                return Err(invalid(current, "place.anchor.after: cyclic placement"));
            }
            let Some(window) = windows.get(current) else {
                return Err(invalid(
                    name,
                    format_args!("place.anchor.after: unknown window {current:?}"),
                ));
            };
            let Placement::Anchor(Anchor {
                after: Some(after), ..
            }) = &window.place
            else {
                break;
            };
            current = after;
        }
        resolved.append(&mut chain);
    }
    Ok(())
}

fn invalid(window: &str, message: impl ToString) -> Error {
    Error::Invalid {
        window: window.into(),
        message: message.to_string(),
    }
}

fn asset_id(window: &str, field: &str, id: &str) -> Result<(), Error> {
    if !is_valid_asset_id(id) {
        return Err(invalid(
            window,
            format_args!("{field}: invalid layout asset ID {id:?}"),
        ));
    }
    Ok(())
}
