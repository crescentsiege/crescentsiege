//! Geometry and state shared by map input and painting.

use cs_formats::{
    layout::registry::{Placement, Window},
    table::{RowRef, Value as Cell},
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{NodeId, draw::UiQuad, tree::UiTree};
use serde::{Deserialize, Serialize};

use crate::m10::{field, profile_str, town::row_int};

pub(crate) const MAP: &str = "world_map";
pub(crate) const NOTES: &str = "state.map_notes";

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct Note {
    pub page: u16,
    pub kind: u8,
    pub u: f32,
    pub v: f32,
    pub text: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Projection {
    pub pixels: [f32; 4],
    world: [f32; 4],
    scale: [f32; 2],
}

impl Projection {
    pub(crate) fn new(pixels: [f32; 4], world: [f32; 4], uniform: bool) -> Option<Self> {
        let [l, t, r, b] = pixels;
        let [x, z, xmax, zmax] = world;
        let mut scale = [(r - l) / (xmax - x), (b - t) / (zmax - z)];
        if !(l < r && t < b && x < xmax && z < zmax && scale.iter().all(|v| v.is_finite() && *v > 0.0)) {
            return None;
        }
        if uniform {
            let mean = scale[0] * 0.5 + scale[1] * 0.5;
            scale = [mean; 2];
        }
        Some(Self { pixels, world, scale })
    }

    pub(crate) fn point(self, pos: [f32; 2]) -> Option<[f32; 2]> {
        let [x, z] = pos;
        let [x0, z0, x1, z1] = self.world;
        ((x0..=x1).contains(&x) && (z0..=z1).contains(&z)).then(|| self.project(pos))
    }

    pub(crate) fn project(self, [x, z]: [f32; 2]) -> [f32; 2] {
        [
            self.pixels[0] + (x - self.world[0]) * self.scale[0],
            self.pixels[1] + (z - self.world[1]) * self.scale[1],
        ]
    }

    pub(crate) fn inverse(self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.world[0] + (x - self.pixels[0]) / self.scale[0],
            self.world[1] + (y - self.pixels[1]) / self.scale[1],
        ]
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Marker {
    pub pos: [f32; 2],
    pub image: String,
    pub size: f32,
    pub text: String,
}

impl Marker {
    pub(crate) fn quad(
        &self,
        centre: [f32; 2],
        clip: [f32; 4],
        filter: cs_ui::draw::UiFilter,
    ) -> Option<UiQuad> {
        let [x, y] = centre;
        let half = self.size * 0.5;
        let [l, t, r, b] = clip;
        let cut = [
            (x - half).max(l),
            (y - half).max(t),
            (x + half).min(r),
            (y + half).min(b),
        ];
        let [left, top, right, bottom] = cut;
        if !(left < right && top < bottom && self.size > 0.0) {
            return None;
        }
        let uv = [
            (left - x + half) / self.size,
            (top - y + half) / self.size,
            (right - x + half) / self.size,
            (bottom - y + half) / self.size,
        ];
        Some(cs_render::hud::minimap::picture(
            &self.image,
            cut,
            uv,
            255,
            filter,
        ))
    }
}

pub(crate) fn kind(profile: &Profile, id: u8) -> Option<&ProfileValue> {
    profile
        .list("hlp.world_map.note_kinds")?
        .iter()
        .find(|row| row_int(row, "kind") == Some(id.into()))
}

pub(crate) fn marker(row: &ProfileValue, pos: [f32; 2], scale: f32, text: String) -> Option<Marker> {
    Some(Marker {
        pos,
        image: field(row, "image").and_then(profile_str)?.to_owned(),
        size: row_int(row, "size")? as f32 * scale,
        text,
    })
}

/// The world map's size index (HLP-064): 0 for its base layout, plus one for each further `by_width` threshold
/// (LAY-041) the viewport width reaches, in increasing `min_width` order. A window without `by_width` has index 0.
pub(crate) fn size_index(window: &Window, width: u32) -> usize {
    let mut reached = match &window.place {
        Placement::ByWidth(variants) => variants
            .iter()
            .map(|variant| variant.min_width)
            .filter(|&min_width| min_width <= width)
            .collect(),
        _ => Vec::new(),
    };
    if window.layout.is_some() {
        reached.push(0);
    }
    reached.sort_unstable();
    reached.dedup();
    reached.len().saturating_sub(1)
}

/// The page list's row spacing (HLP-064, UIS-035): `hlp.world_map.list_spacing` at the size index, the last
/// entry for an index past the end.
pub(crate) fn list_spacing(profile: &Profile, size_index: usize) -> i32 {
    const DEFAULT: [i64; 3] = [3, 4, 8];
    let entries = profile.list("hlp.world_map.list_spacing").unwrap_or_default();
    let entry = match entries.get(size_index).or_else(|| entries.last()) {
        Some(ProfileValue::Int(value)) => Some(*value),
        _ => DEFAULT.get(size_index).or(DEFAULT.last()).copied(),
    };
    entry.and_then(|value| i32::try_from(value).ok()).unwrap_or(0)
}

pub(crate) fn column(value: Option<Cell<'_>>) -> Option<&str> {
    match value? {
        Cell::Text(value) | Cell::Str(value) | Cell::Enum { name: value, .. } => Some(value),
        _ => None,
    }
}

pub(crate) fn number(value: Option<Cell<'_>>) -> Option<u64> {
    match value? {
        Cell::UInt(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn float(value: Option<Cell<'_>>) -> Option<f32> {
    match value? {
        Cell::F32(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn zone_in(row: RowRef<'_>, key: &str, zone: u16) -> bool {
    matches!(row.get(key), Some(Cell::List(zones)) if zones.contains(&Cell::UInt(zone.into())))
}

pub(crate) fn node_rect(tree: &UiTree, id: NodeId) -> Option<[f32; 4]> {
    let rect = tree.node(id)?.rect.map(|value| value as f32);
    let [l, t, r, b] = rect;
    (l < r && t < b).then_some(rect)
}

pub(crate) fn projection(
    profile: &Profile,
    tree: &UiTree,
    row: RowRef<'_>,
    nation: u32,
) -> Option<Projection> {
    let area = crate::m10::resolve_control_for_nation(profile, tree, MAP, column(row.get("area"))?, nation)?;
    let Cell::List(bounds) = row.get("world")? else {
        return None;
    };
    let [Cell::F32(x), Cell::F32(z), Cell::F32(x1), Cell::F32(z1)] = bounds.as_slice() else {
        return None;
    };
    Projection::new(
        node_rect(tree, area)?,
        [*x, *z, *x1, *z1],
        row.get("uniform") == Some(Cell::Bool(true)),
    )
}

pub(crate) fn contains([l, t, r, b]: [f32; 4], [x, y]: [f32; 2]) -> bool {
    x > l && x < r && y > t && y < b
}

pub(crate) fn centre(note: &Note, [l, t, r, b]: [f32; 4]) -> [f32; 2] {
    [l + note.u * (r - l), t + note.v * (b - t)]
}

pub(crate) fn anchored(area: [f32; 4], [x, y]: [f32; 2], size: [f32; 2], gap: f32) -> [i32; 2] {
    let [w, h] = size;
    let [l, t, r, b] = area;
    let candidates = [
        [x, y + gap],
        [x - w, y + gap],
        [x - w, y - gap - h],
        [x, y - gap - h],
    ];
    candidates
        .into_iter()
        .find(|&[x, y]| x >= l && y >= t && x + w <= r && y + h <= b)
        .unwrap_or([x, y + gap])
        .map(|v| v.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_hlp_07_uniform_and_independent_axes_round_trip() {
        let bounds = [-100.0, -50.0, 100.0, 50.0];
        let rect = [100.0, 200.0, 500.0, 900.0];
        for (uniform, expected) in [(false, [160.0, 340.0]), (true, [235.0, 290.0])] {
            let projection = Projection::new(rect, bounds, uniform).unwrap();
            let foot = projection.point([-70.0, -30.0]).unwrap();
            assert_eq!(foot, expected);
            assert_eq!(projection.inverse(foot), [-70.0, -30.0]);
            assert!(projection.point([-101.0, 0.0]).is_none());
        }
        assert!(Projection::new([1.0; 4], bounds, true).is_none());
        assert!(Projection::new(rect, [1.0; 4], true).is_none());
    }

    #[test]
    fn hlp_073_editor_takes_the_first_corner_that_fits_inside_the_note_area() {
        let area = [0.0, 0.0, 200.0, 100.0];
        let size = [60.0, 30.0];
        // Below right: top-left at the centre plus the gap down.
        assert_eq!(anchored(area, [20.0, 20.0], size, 16.0), [20, 36]);
        // Below left when the right edge would leave the area.
        assert_eq!(anchored(area, [180.0, 20.0], size, 16.0), [120, 36]);
        // Above left when neither below fits.
        assert_eq!(anchored(area, [180.0, 90.0], size, 16.0), [120, 44]);
        // Above right when only it fits.
        assert_eq!(anchored(area, [20.0, 90.0], size, 16.0), [20, 44]);
        // None fits: below right.
        assert_eq!(
            anchored([0.0, 0.0, 50.0, 50.0], [25.0, 25.0], size, 16.0),
            [25, 41]
        );
    }

    #[test]
    fn hlp_070_notes_keep_page_relative_centres_across_area_changes() {
        let note = Note {
            page: 2,
            kind: 0,
            u: 0.25,
            v: 0.5,
            text: "fixture".into(),
        };
        assert_eq!(centre(&note, [100.0, 200.0, 300.0, 400.0]), [150.0, 300.0]);
        // The same note at another resolution stays at the same fraction of `area_notes`.
        assert_eq!(centre(&note, [0.0, 0.0, 800.0, 600.0]), [200.0, 300.0]);
        // The store round-trips through the character setting's TOML form unchanged.
        let value = toml::Value::try_from(&note).unwrap();
        assert_eq!(value.try_into::<Note>().unwrap(), note);
        // Limits above SET-015's (256 notes of 40 bytes) fail profile loading.
        let load = |values: &str| {
            let source = cs_profile::MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='notes-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['helper_ui']",
                )
                .with("profile/ui/helper.toml", format!("[hlp.world_map]\n{values}"));
            Profile::load(
                &source,
                &cs_profile::engine::profile_schema().unwrap(),
                &cs_profile::engine::engine_tables().unwrap(),
            )
        };
        assert!(load("max_notes=256\nnote_bytes=40").is_ok());
        assert!(load("max_notes=257").is_err());
        assert!(load("note_bytes=41").is_err());
    }

    #[test]
    fn hlp_064_size_index_counts_the_width_thresholds_reached() {
        use cs_formats::layout::registry::{WidthVariant, WindowLayout};
        let variant = |min_width| WidthVariant {
            min_width,
            layout: format!("ui/map{min_width}.cslayout"),
        };
        let window = |layout: Option<&str>, place| Window {
            layout: layout.map(|id| WindowLayout::Shared(id.into())),
            place,
            centre_on: None,
            centre_halves: false,
            styles: Vec::new(),
            save_position: false,
            slide: None,
            template: false,
            close_button: None,
            form: Default::default(),
        };
        // A base layout with variants from 1600 and 1280, listed in any order.
        let sized = window(
            Some("ui/map.cslayout"),
            Placement::ByWidth(vec![variant(1600), variant(1280)]),
        );
        for (width, index) in [(800, 0), (1279, 0), (1280, 1), (1599, 1), (1600, 2), (2560, 2)] {
            assert_eq!(size_index(&sized, width), index, "width {width}");
        }
        // A variant from 0 stands in for the base layout.
        let zero = window(
            Some("ui/map.cslayout"),
            Placement::ByWidth(vec![variant(0), variant(1280), variant(1600)]),
        );
        assert_eq!(
            [1024, 1280, 1600].map(|width| size_index(&zero, width)),
            [0, 1, 2]
        );
        // No variant reached and no base layout, or no `by_width` at all: index 0.
        let bare = window(None, Placement::ByWidth(vec![variant(1280), variant(1600)]));
        assert_eq!(
            [1024, 1280, 1600].map(|width| size_index(&bare, width)),
            [0, 0, 1]
        );
        assert_eq!(
            size_index(&window(Some("ui/map.cslayout"), Placement::File), 4000),
            0
        );
    }

    #[test]
    fn hlp_064_list_spacing_defaults_to_3_4_8_and_bounds_each_entry() {
        let load = |values: &str| {
            let source = cs_profile::MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='spacing-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['helper_ui']",
                )
                .with("profile/ui/helper.toml", format!("[hlp.world_map]\n{values}"));
            Profile::load(
                &source,
                &cs_profile::engine::profile_schema().unwrap(),
                &cs_profile::engine::engine_tables().unwrap(),
            )
        };
        let profile = load("").unwrap();
        assert_eq!(
            [0, 1, 2, 3].map(|index| list_spacing(&profile, index)),
            [3, 4, 8, 8]
        );
        let profile = load("list_spacing=[0, 64, 7]").unwrap();
        assert_eq!([0, 1, 2].map(|index| list_spacing(&profile, index)), [0, 64, 7]);
        assert!(load("list_spacing=[0, 65, 7]").is_err());
        assert!(load("list_spacing=[-1, 4, 8]").is_err());
        assert!(load("list_spacing=[3, 4]").is_err());
        assert!(load("list_spacing=[3, 4, 8, 9]").is_err());
    }

    #[test]
    fn t_hlp_08_marker_crops_texture_and_hit_rect_together() {
        let marker = Marker {
            pos: [90.0, 40.0],
            image: "tex/pin.ktx2".into(),
            size: 20.0,
            text: String::new(),
        };
        let quad = marker
            .quad(marker.pos, [0.0, 0.0, 94.0, 70.0], cs_ui::draw::UiFilter::Point)
            .unwrap();
        assert_eq!(quad.rect, [80.0, 30.0, 94.0, 50.0]);
        assert_eq!(quad.uv, [0.0, 0.0, 0.7, 1.0]);
        assert!(contains(quad.rect, [93.0, 45.0]));
        assert!(!contains(quad.rect, [96.0, 45.0]));
    }
}
