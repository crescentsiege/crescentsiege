//! Character LOD, culling and part mesh selection (CHR-051).

use cs_formats::character::descriptor::{Character, LOD_LEVELS, LodThresholds};
use cs_formats::character::part::{PartData, PartPrimitive};
use cs_formats::mesh::Indices;

/// Inputs to the projected-size LOD calculation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodInput {
    /// Camera vertical field of view in radians.
    pub vertical_fov: f32,
    /// Distance from the camera to the character, in metres.
    pub distance: f32,
    /// The character's effective horizontal scale.
    pub horizontal_scale: f32,
    /// The unscaled character radius, in metres.
    pub radius: f32,
}

/// Which threshold row to use this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LodPass {
    /// The update uses row zero.
    Update,
    /// Draw uses the current crowding level and the video detail setting.
    Draw {
        /// Number of nearby characters for the profile's crowding thresholds.
        nearby: usize,
        /// Whether `video.character_detail` is reduced.
        reduced_detail: bool,
    },
    /// The own entity draws with row zero whatever the crowding level and the setting, `finer` LODs
    /// finer than chosen (not below zero). With `finer` above zero, a value matching no threshold
    /// gives LOD 4 − `finer` instead of no draw (Q-1587).
    Own {
        /// `lod.own_finer`.
        finer: usize,
    },
}

/// A character LOD and the continuous value used to select it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodSelection {
    /// The part and cloak LOD index. Zero is most detailed.
    pub index: usize,
    /// The same projected-size value can drive progressive plug detail.
    pub value: f32,
}

/// Chooses the first LOD whose threshold exceeds the projected-size value.
///
/// Each crowding threshold is the minimum count for advancing one row. The descriptor's table
/// overrides the profile's when present. Returns `None` when no threshold matches or the view
/// inputs are invalid. Run the visibility test separately, after controller advancement on update.
#[must_use]
pub fn select_lod(
    character: &Character,
    profile_thresholds: &LodThresholds,
    crowding: &[usize],
    pass: LodPass,
    input: LodInput,
) -> Option<LodSelection> {
    let LodInput {
        vertical_fov,
        distance,
        horizontal_scale,
        radius,
    } = input;
    if ![vertical_fov, distance, horizontal_scale, radius]
        .into_iter()
        .all(f32::is_finite)
        || vertical_fov <= 0.0
        || distance < 0.0
        || horizontal_scale <= 0.0
        || radius <= 0.0
    {
        return None;
    }
    let row = match pass {
        LodPass::Update | LodPass::Own { .. } => 0,
        LodPass::Draw {
            nearby,
            reduced_detail,
        } => crowding
            .iter()
            .filter(|&&threshold| nearby >= threshold)
            .count()
            .saturating_add(usize::from(reduced_detail)),
    };
    let value = (f64::from(vertical_fov) * f64::from(distance)
        / (f64::from(horizontal_scale) * f64::from(radius))) as f32;
    let table = character.lod.as_ref().unwrap_or(profile_thresholds);
    let index = match (table.lod(row, value), pass) {
        (Some(index), LodPass::Own { finer }) => index.saturating_sub(finer),
        (None, LodPass::Own { finer }) if finer > 0 => LOD_LEVELS.saturating_sub(finer),
        (index, _) => index?,
    };
    Some(LodSelection { index, value })
}

/// Profile constants for the character visibility tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Culling {
    /// Extra far-plane distance per metre of character radius.
    pub far_radius_factor: f32,
    /// Sphere radius per metre of character radius.
    pub sphere_radius_factor: f32,
    /// Constant added to each sphere radius, in metres.
    pub sphere_radius_margin: f32,
    /// Elevation of the second sphere above the first, in metres.
    pub upper_sphere_height: f32,
}

impl Default for Culling {
    fn default() -> Self {
        Self {
            far_radius_factor: 2.0,
            sphere_radius_factor: 3.0,
            sphere_radius_margin: 2.0,
            upper_sphere_height: 1.8,
        }
    }
}

impl Culling {
    /// Tests the extended far plane, then checks whether either world-space sphere intersects
    /// the camera frustum. The callback takes a sphere centre and radius.
    #[must_use]
    pub fn is_visible(
        &self,
        position: [f32; 3],
        distance: f32,
        radius: f32,
        far_plane: f32,
        mut intersects_frustum: impl FnMut([f32; 3], f32) -> bool,
    ) -> bool {
        let limit = far_plane + self.far_radius_factor * radius;
        let sphere_radius = self.sphere_radius_factor * radius + self.sphere_radius_margin;
        let [x, y, z] = position;
        let upper_centre = [x, y + self.upper_sphere_height, z];
        if ![distance, radius, far_plane, limit, sphere_radius]
            .into_iter()
            .chain(position)
            .chain(upper_centre)
            .all(f32::is_finite)
            || !(0.0..=limit).contains(&distance)
            || radius <= 0.0
            || far_plane < 0.0
            || sphere_radius < 0.0
        {
            return false;
        }
        intersects_frustum(position, sphere_radius) || intersects_frustum(upper_centre, sphere_radius)
    }

    /// The sphere test of [`Self::is_visible`] without its far-plane distance test, for characters
    /// drawn whatever their distance (GST-091 step 4, Q-1588).
    #[must_use]
    pub fn in_frustum(
        &self,
        position: [f32; 3],
        radius: f32,
        mut intersects_frustum: impl FnMut([f32; 3], f32) -> bool,
    ) -> bool {
        let sphere_radius = self.sphere_radius_factor * radius + self.sphere_radius_margin;
        let [x, y, z] = position;
        let upper_centre = [x, y + self.upper_sphere_height, z];
        if ![radius, sphere_radius]
            .into_iter()
            .chain(position)
            .chain(upper_centre)
            .all(f32::is_finite)
            || radius <= 0.0
            || sphere_radius < 0.0
        {
            return false;
        }
        intersects_frustum(position, sphere_radius) || intersects_frustum(upper_centre, sphere_radius)
    }
}

/// The drawable primitives of the selected part LOD, in asset order. A missing or empty
/// LOD yields no primitives.
pub fn part_primitives(part: &PartData, lod: usize) -> impl Iterator<Item = &PartPrimitive> {
    part.lods
        .get(lod)
        .and_then(Option::as_deref)
        .into_iter()
        .flatten()
        .filter(|primitive| {
            primitive.positions.len() >= 3
                && match &primitive.indices {
                    Indices::None => true,
                    Indices::U16(indices) => indices.len() >= 3,
                    Indices::U32(indices) => indices.len() >= 3,
                }
        })
}
