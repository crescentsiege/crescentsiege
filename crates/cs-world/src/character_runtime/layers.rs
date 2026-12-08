//! Joint range selection for an optional upper-body clip (CHR-052).

use std::fmt;

use cs_formats::character::descriptor::SetReport;
use cs_formats::character::skeleton::Mat4;

/// Input pose lengths differ. The current pose is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoseLengthMismatch;

impl fmt::Display for PoseLengthMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("character layer poses must have matching joint counts")
    }
}

impl std::error::Error for PoseLengthMismatch {}

/// Updates the current character-space pose using the ranges from `CharacterSet::check`.
///
/// With an upper pose, joint zero and the inclusive lower range follow the main pose, then
/// the inclusive upper range takes its matrices from the upper pose. Main takes precedence at
/// the root or on overlap. The other joints retain their previous matrices. With only a main
/// pose, every joint follows it. Parts use the resulting matrices according to their weights.
///
/// # Errors
/// Returns an error if the supplied poses have different joint counts.
pub fn apply_layers(
    layers: &SetReport,
    current: &mut [Mat4],
    main: &[Mat4],
    upper: Option<&[Mat4]>,
) -> Result<(), PoseLengthMismatch> {
    if current.len() != main.len() || upper.is_some_and(|pose| pose.len() != current.len()) {
        return Err(PoseLengthMismatch);
    }
    let Some(upper) = upper else {
        current.copy_from_slice(main);
        return Ok(());
    };
    for (joint, ((matrix, main), upper)) in current.iter_mut().zip(main).zip(upper).enumerate() {
        if joint == 0 || layers.lower.as_ref().is_some_and(|range| range.contains(&joint)) {
            *matrix = *main;
        } else if layers.upper.as_ref().is_some_and(|range| range.contains(&joint)) {
            *matrix = *upper;
        }
    }
    Ok(())
}
