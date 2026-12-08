//! Warp selection and zone object interactions (NQP-010 to NQP-013, NQP-032).

use std::collections::BTreeMap;

use cs_formats::table::{Table, Value};
use cs_world::{
    movement::Vec3,
    zone::{ObjectMotion, PartTarget},
};

use crate::session::messages::state_bits;

#[derive(Debug)]
struct Motion {
    visible: bool,
    rate: f32,
    parts: Vec<PartTarget>,
    text: Option<String>,
    text_outdoor: Option<String>,
    colour: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Motions(BTreeMap<(u16, bool), Motion>);

impl Motions {
    pub(crate) fn new(table: Option<&Table>) -> Self {
        let rows = table
            .into_iter()
            .flat_map(Table::rows)
            .filter_map(|row| {
                let Some(Value::UInt(kind)) = row.get("kind") else {
                    return None;
                };
                let Some(Value::Bool(open)) = row.get("open") else {
                    return None;
                };
                let Some(Value::F32(rate)) = row.get("rate") else {
                    return None;
                };
                let Some(Value::List(parts)) = row.get("parts") else {
                    return None;
                };
                let parts = parts
                    .iter()
                    .filter_map(|row| {
                        let get = |field| {
                            row.record_fields()?
                                .find_map(|(key, value)| (key == field).then_some(value))
                        };
                        let Value::UInt(part) = get("part")? else {
                            return None;
                        };
                        let Value::F32(angle) = get("angle")? else {
                            return None;
                        };
                        let axis = match get("axis")? {
                            Value::Enum { name: "x", .. } => Vec3::X,
                            Value::Enum { name: "y", .. } => Vec3::Y,
                            Value::Enum { name: "z", .. } => Vec3::Z,
                            _ => return None,
                        };
                        Some(PartTarget {
                            part: *part as usize,
                            angle: *angle,
                            axis,
                        })
                    })
                    .collect();
                let text = |field| match row.get(field) {
                    Some(Value::Text(id)) => Some(id.to_owned()),
                    _ => None,
                };
                let colour = match row.get("colour") {
                    Some(Value::UInt(value)) => value as u32,
                    _ => 0xffff_ffff,
                };
                Some((
                    (kind as u16, open),
                    Motion {
                        visible: !matches!(row.get("visible"), Some(Value::Bool(false))),
                        rate,
                        parts,
                        text: text("text"),
                        text_outdoor: text("text_outdoor"),
                        colour,
                    },
                ))
            })
            .collect();
        Self(rows)
    }

    pub(crate) fn for_state(&self, kind: u16, state: u32) -> Option<ObjectMotion<'_>> {
        let row = self.0.get(&(kind, state & state_bits::OPEN != 0))?;
        Some(ObjectMotion {
            visible: row.visible,
            rate: row.rate,
            parts: &row.parts,
        })
    }

    pub(crate) fn text(&self, kind: u16, open: bool, indoor: bool) -> Option<(&str, u32)> {
        let row = self.0.get(&(kind, open))?;
        let text = if indoor {
            row.text.as_deref()?
        } else {
            row.text_outdoor.as_deref().or(row.text.as_deref())?
        };
        Some((text, row.colour))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_nqp_02_motion_rows_keep_independent_part_axes_and_notice_destinations() {
        let tables = cs_profile::engine::engine_tables().unwrap();
        let schema = tables.get("object_motions").unwrap();
        let compiled = cs_formats::table::source::compile_with_schema(
            schema,
            "tables/object_motions.toml",
            br#"
[[row]]
kind=7
open=true
visible=true
rate=2.0
parts=[{part=0,axis='x',angle=1.0},{part=1,axis='z',angle=-0.5}]
text='fixture.indoor'
text_outdoor='fixture.outdoor'
colour=0xff123456
[[row]]
kind=7
open=false
visible=false
rate=3.0
parts=[{part=0,axis='x',angle=0.0},{part=1,axis='z',angle=0.0}]
colour=0xffffffff
"#,
            &cs_formats::table::NoResolver,
            &Default::default(),
        )
        .unwrap();
        let table = Table::from_bytes_expecting(&compiled.bytes, schema).unwrap();
        let motions = Motions::new(Some(&table));
        let open = motions
            .for_state(7, state_bits::OPEN | state_bits::PROTECTED)
            .unwrap();
        assert_eq!(open.rate, 2.0);
        assert!(open.visible);
        assert_eq!(
            open.parts
                .iter()
                .map(|part| (part.part, part.axis, part.angle))
                .collect::<Vec<_>>(),
            [(0, Vec3::X, 1.0), (1, Vec3::Z, -0.5)]
        );
        assert!(!motions.for_state(7, 0).unwrap().visible);
        assert_eq!(motions.text(7, true, true), Some(("fixture.indoor", 0xff12_3456)));
        assert_eq!(
            motions.text(7, true, false),
            Some(("fixture.outdoor", 0xff12_3456))
        );
        assert!(motions.text(7, false, true).is_none());
    }
}
