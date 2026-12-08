//! War status, objective snapshots and timer presentation (WKC-020 to WKC-025).

use std::{collections::BTreeMap, num::NonZeroU8};

use cs_formats::{
    strings::format::Value,
    table::{RowRef, Value as Cell},
};
use cs_profile::Profile;
use cs_ui::windows::WindowId;
use cs_world::zone::Emblem;

use crate::{
    front::roles::FrontContent,
    m10::{field, map, profile_str},
    session::{messages::ServerMessage, war::WarPhase},
};

use super::{integer, list};

#[derive(Default)]
pub(crate) struct Status {
    pub timers: [Option<Timer>; 8],
    pub copies: [Option<WindowId>; 8],
    wars: BTreeMap<u16, War>,
    pub maps: BTreeMap<&'static str, bool>,
    pub waiting: Option<(u16, f64)>,
    pub changed: Option<Option<u8>>,
}

pub(crate) struct Timer {
    pub kind: u16,
    seconds: Option<u32>,
    value: Option<i32>,
    at: f64,
}

pub(crate) struct War {
    pub phase: WarPhase,
    zones: Option<Vec<u16>>,
    pub seconds: Option<u32>,
    pub winner: Option<u8>,
    pub last_winner: Option<u8>,
    pub objectives: Option<BTreeMap<u8, u8>>,
    snapshot: bool,
    pub scores: BTreeMap<u8, i32>,
}

impl Default for War {
    fn default() -> Self {
        Self {
            phase: WarPhase::Closed,
            zones: None,
            seconds: None,
            winner: None,
            last_winner: None,
            objectives: None,
            snapshot: false,
            scores: BTreeMap::new(),
        }
    }
}

impl Status {
    pub fn observe(&mut self, message: &ServerMessage, now: f64, content: &FrontContent) {
        match message {
            ServerMessage::Timer {
                slot,
                kind,
                seconds,
                value,
            } => {
                if i64::from(*slot) < content.profile.int("wkc.timer.slots").unwrap_or(5)
                    && let Some(timer) = self.timers.get_mut(usize::from(*slot))
                {
                    *timer = (*kind != 0).then_some(Timer {
                        kind: *kind,
                        seconds: *seconds,
                        value: *value,
                        at: now,
                    });
                }
            }
            ServerMessage::WarState {
                war,
                state,
                zones,
                seconds,
                winner,
                last_winner,
            } => {
                let war = self.wars.entry(*war).or_default();
                war.phase = *state;
                war.zones.get_or_insert_with(Vec::new).clone_from(zones);
                war.seconds = *seconds;
                war.winner = *winner;
                war.last_winner = *last_winner;
            }
            ServerMessage::WarObjectives { war, owners } => {
                let status = self.wars.entry(*war).or_default();
                status.objectives = Some(owners.iter().map(|owner| (owner.index, owner.owner)).collect());
                status.snapshot = true;
                if self.waiting.is_some_and(|(pending, _)| pending == *war) {
                    self.waiting = None;
                }
            }
            ServerMessage::WarObjectiveChange { war, index, owner } => {
                let objectives = &mut self.wars.entry(*war).or_default().objectives;
                let known = objectives.is_some();
                let old = objectives
                    .get_or_insert_with(BTreeMap::new)
                    .insert(*index, *owner);
                self.changed = known.then_some(old);
            }
            ServerMessage::WarScore { war, scores } => {
                if let Some(war) = self.wars.get_mut(war).filter(|war| war.snapshot) {
                    war.scores = scores.iter().map(|score| (score.nation, score.score)).collect();
                }
            }
            ServerMessage::ZoneChange { .. } => {
                for war in self.wars.values_mut() {
                    war.objectives = None;
                    war.snapshot = false;
                    war.scores.clear();
                }
                self.waiting = None;
                self.maps.clear();
            }
            _ => {}
        }
    }

    pub fn war(&self, id: u16) -> Option<&War> {
        self.wars.get(&id)
    }

    pub fn war_for_zone(&self, profile: &Profile, zone: u16) -> Option<u16> {
        self.wars
            .iter()
            .filter(|(_, war)| war.zones.as_ref().is_some_and(|zones| zones.contains(&zone)))
            .min_by_key(|(_, war)| war.phase == WarPhase::Closed)
            .map(|(&id, _)| id)
            .or_else(|| {
                profile.list("war.definitions")?.iter().find_map(|row| {
                    let id = u16::try_from(integer(row, "id")?).ok()?;
                    (self.reported_zones(id).is_none() && profile_war_zone(row, zone)).then_some(id)
                })
            })
    }

    fn reported_zones(&self, war: u16) -> Option<&[u16]> {
        self.war(war)?.zones.as_deref()
    }

    pub fn war_has_zone(&self, profile: &Profile, war: u16, zone: u16) -> bool {
        self.reported_zones(war).map_or_else(
            || {
                profile
                    .list("war.definitions")
                    .unwrap_or_default()
                    .iter()
                    .any(|row| integer(row, "id") == Some(i64::from(war)) && profile_war_zone(row, zone))
            },
            |zones| zones.contains(&zone),
        )
    }

    pub fn emblems(&self, profile: &Profile, zone: u16) -> Vec<(NonZeroU8, Emblem)> {
        let Some(war) = self.war_for_zone(profile, zone) else {
            return Vec::new();
        };
        let Some(owners) = self.war(war).and_then(|war| war.objectives.as_ref()) else {
            return Vec::new();
        };
        profile
            .list("wkc.objective_flags")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                if integer(row, "war")? != i64::from(war) {
                    return None;
                }
                let index = u8::try_from(integer(row, "index")?).ok()?;
                let slot = NonZeroU8::new(u8::try_from(integer(row, "slot")?).ok()?)?;
                let owner = *owners.get(&index)?;
                let emblem = list(row, "textures")
                    .iter()
                    .find(|row| integer(row, "owner") == Some(i64::from(owner)))
                    .and_then(|row| field(row, "texture").and_then(profile_str))
                    .map_or(Emblem::Hidden, |asset| Emblem::Texture(asset.into()));
                Some((slot, emblem))
            })
            .collect()
    }
}

fn profile_war_zone(row: &cs_profile::ProfileValue, zone: u16) -> bool {
    list(row, "zones").contains(&i64::from(zone).into())
}

pub(crate) fn objectives(content: &FrontContent, war: u16) -> impl Iterator<Item = RowRef<'_>> {
    content
        .tables
        .get("war_objectives")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter(move |row| map::number(row.get("war")) == Some(war.into()))
}

/// Resolve exclusions from the timers that can actually display. A cycle gives
/// priority to the lowest slot among its remaining members.
pub(crate) fn visible_slots<'a>(rows: impl Iterator<Item = Option<RowRef<'a>>>) -> u8 {
    let mut active = 0_u8;
    let masks: Vec<_> = rows
        .take(8)
        .enumerate()
        .map(|(index, row)| {
            let Some(row) = row else { return 0 };
            active |= 1 << index;
            let Some(Cell::List(exclusive)) = row.get("exclusive") else {
                return 0;
            };
            exclusive
                .into_iter()
                .filter_map(|slot| map::number(Some(slot)))
                .filter(|slot| *slot < 8 && *slot != index as u64)
                .fold(0, |mask, slot| mask | (1 << slot))
        })
        .collect();
    let mut shown = 0_u8;
    while active != 0 {
        let excluded = masks
            .iter()
            .enumerate()
            .filter(|(i, _)| active & (1 << i) != 0)
            .fold(0, |excluded, (_, mask)| excluded | mask);
        let candidates = active & !excluded;
        let index = if candidates == 0 { active } else { candidates }.trailing_zeros() as usize;
        let bit = 1_u8 << index;
        shown |= bit;
        active &= !(bit | masks.get(index).copied().unwrap_or_default());
    }
    shown
}

pub(crate) struct TimerText {
    pub time: String,
    pub note: Option<String>,
    pub tooltip: Option<String>,
}

impl Timer {
    pub fn text<'a>(
        &self,
        row: RowRef<'_>,
        now: f64,
        items: impl DoubleEndedIterator<Item = &'a crate::session::messages::ItemInst>,
        format: impl Fn(&str, &[(&str, Value<'_>)]) -> String,
    ) -> Option<TimerText> {
        let kind = map::column(row.get("format"))?;
        // `{hh}`, `{mm}`, `{ss}`: numbers for typed slots such as `{mm:int:02}`, with two-digit text for untyped
        // slots (STR-010, Q-1570). Other kinds leave them blank.
        let mut clock = None;
        let (bare, value) = match kind {
            "hours_minutes" | "minutes_seconds" => {
                let seconds = u64::from(self.seconds?.saturating_sub((now - self.at).floor() as u32));
                let minutes = if kind == "hours_minutes" {
                    seconds / 60 % 60
                } else {
                    seconds / 60
                };
                let fields =
                    [seconds / 3600, minutes, seconds % 60].map(|number| (format!("{number:02}"), number));
                let [(hh, _), (mm, _), (ss, _)] = &fields;
                let bare = if kind == "hours_minutes" {
                    format!("{hh}:{mm}")
                } else {
                    format!("{mm}:{ss}")
                };
                clock = Some(fields);
                (bare, Value::Blank)
            }
            "value" => {
                let value = self.value?;
                if let Some(Cell::List(bounds)) = row.get("range")
                    && let [Cell::Int(min), Cell::Int(max)] = bounds.as_slice()
                    && !(min < &i64::from(value) && &i64::from(value) < max)
                {
                    return None;
                }
                (value.to_string(), Value::Int(value.into()))
            }
            "item_count" => {
                let ids = row.get("items");
                let mut stacks = items.filter(|item| {
                    matches!(&ids, Some(Cell::List(ids)) if ids.contains(&Cell::UInt(item.item.into())))
                });
                let count = if map::column(row.get("count")) == Some("last_stack") {
                    stacks.next_back().map_or(0, |item| u64::from(item.count))
                } else {
                    stacks.map(|item| u64::from(item.count)).sum()
                };
                (count.to_string(), Value::UInt(count))
            }
            _ => return None,
        };
        let [hh, mm, ss] = match &clock {
            Some(fields) => fields.each_ref().map(|(text, number)| Value::Shown {
                text,
                number: *number,
            }),
            None => [Value::Blank; 3],
        };
        let time = map::column(row.get("text")).map_or_else(
            || bare,
            |id| format(id, &[("value", value), ("hh", hh), ("mm", mm), ("ss", ss)]),
        );
        Some(TimerText {
            time,
            note: map::column(row.get("note")).map(|id| format(id, &[])),
            tooltip: map::column(row.get("tooltip")).map(|id| format(id, &[])),
        })
    }
}

#[derive(Default)]
pub(crate) struct MapOverlay {
    pub quads: Vec<cs_ui::draw::UiQuad>,
    pub labels: Vec<MapLabel>,
    #[cfg(feature = "dev")]
    pub owners: BTreeMap<u8, u8>,
}

pub(crate) struct MapLabel {
    pub text: String,
    pub rect: [f32; 4],
    pub font: cs_formats::layout::Font,
    pub colour: u32,
}

impl MapOverlay {
    pub fn draw(
        &self,
        controls: &mut cs_ui::controls::Controls,
        list: &mut cs_ui::draw::UiDrawList,
        scale: f32,
    ) -> Result<(), cs_ui::text::TextError> {
        use cs_ui::text::{TextDraw, TextMetrics};
        list.quads.extend(self.quads.iter().cloned());
        for label in &self.labels {
            let [l, t, r, b] = label.rect;
            let size = controls.text_metrics().measure(&label.font, scale, &label.text);
            controls.draw_overlay_text(
                list,
                &label.font,
                scale,
                &label.text,
                (
                    TextDraw {
                        origin: [(l + r - size.width) * 0.5, (t + b - size.line_height) * 0.5],
                        colour: label.colour,
                        ..Default::default()
                    },
                    Some(label.rect),
                ),
            )?;
        }
        Ok(())
    }
}

pub(crate) fn clip_picture(
    [l, t, r, b]: [f32; 4],
    [x, y, x1, y1]: [f32; 4],
    [u, v, u1, v1]: [f32; 4],
) -> Option<([f32; 4], [f32; 4])> {
    let cut @ [cl, ct, cr, cb] = [l.max(x), t.max(y), r.min(x1), b.min(y1)];
    if !(cl < cr && ct < cb) {
        return None;
    }
    let su = (u1 - u) / (r - l);
    let sv = (v1 - v) / (b - t);
    Some((
        cut,
        [
            u + (cl - l) * su,
            v + (ct - t) * sv,
            u + (cr - l) * su,
            v + (cb - t) * sv,
        ],
    ))
}

pub(crate) type MapGeometry<F> = ([f32; 4], bool, F);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::war::ObjectiveOwner;
    use cs_profile::{MemorySource, engine};

    // WKC-020, STR-010: a clock timer's `{value}` is blank, not empty text, so a typed `{value:int}` prints nothing
    // instead of its raw placeholder; the zero-padded `{mm}` and `{ss}` keep their two digits in typed slots.
    #[test]
    fn wkc_020_timer_text_fills_typed_slots() {
        use cs_formats::{
            strings::format::Formatter,
            table::{KeyRef, Lookup, Table, source},
        };
        let tables = engine::engine_tables().unwrap();
        let schema = tables.get("timer_kinds").unwrap();
        let rows = "[[row]]\nid = 1\nformat = 'minutes_seconds'\ntext = 'war.timer'\n";
        let compiled = source::compile_with_schema(
            schema,
            "fixture.toml",
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        let table = Table::from_bytes_expecting(&compiled.bytes, schema).unwrap();
        let timer = Timer {
            kind: 1,
            seconds: Some(65),
            value: None,
            at: 0.0,
        };
        let text = timer
            .text(table.get(1).unwrap(), 0.0, std::iter::empty(), |_, args| {
                Formatter::new("en").format("{mm:int:02}:{ss:int:02}|{value:int}|{hh}|{mm:int}", |name| {
                    args.iter()
                        .find_map(|(key, value)| (*key == name).then_some(*value))
                })
            })
            .unwrap();
        // Numbers: padded by `int:02`, bare in `int`; two-digit text in an untyped slot (Q-1570).
        assert_eq!(text.time, "01:05||00|1");
    }

    #[test]
    fn t_wkc_024_reported_zones_replace_only_that_wars_profile_zones() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name='fixture'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['war']",
            )
            .with(
                "profile/war.toml",
                "[[war]]\nid=1\nname='war.one'\nzones=[10,11]\n[[war]]\nid=2\nname='war.two'\nzones=[20]",
            );
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let content = FrontContent::empty(profile).unwrap();
        let profile = &content.profile;
        let mut status = Status::default();
        status.observe(
            &ServerMessage::WarObjectives {
                war: 1,
                owners: vec![ObjectiveOwner { index: 0, owner: 1 }],
            },
            0.0,
            &content,
        );
        assert_eq!(status.war_for_zone(profile, 10), Some(1));
        let state = |zones, state| ServerMessage::WarState {
            war: 1,
            state,
            zones,
            seconds: None,
            winner: None,
            last_winner: None,
        };
        status.observe(&state(vec![12, 11], WarPhase::Open), 0.0, &content);
        assert_eq!(status.war_for_zone(profile, 10), None);
        assert_eq!(status.war_for_zone(profile, 11), Some(1));
        assert_eq!(status.war_for_zone(profile, 12), Some(1));
        assert_eq!(status.war_for_zone(profile, 20), Some(2));
        assert!(!status.war_has_zone(profile, 1, 10));
        assert!(status.war_has_zone(profile, 1, 12));
        status.observe(&state(vec![], WarPhase::Closed), 0.0, &content);
        assert_eq!(status.war_for_zone(profile, 11), None);
        assert!(!status.war_has_zone(profile, 1, 11));
    }

    // WKC-025: a flag row sets its slot to the known owner's texture, an owner without a row hides the slot, and
    // owners not known yet (before any snapshot, or after a zone change) leave the slot unset.
    #[test]
    fn t_wkc_025_objective_flags_follow_known_owners_and_forget_them_on_zone_change() {
        use cs_world::zone::Emblem;
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='fixture'\nversion='1.0.0'\nprofile_api='1.15'\n[parts]\nvalues=['war','wkc']",
            )
            .with(
                "profile/war.toml",
                "[[war]]\nid=1\nname='war.one'\nzones=[10]\n[[war]]\nid=2\nname='war.two'\nzones=[20]",
            )
            .with(
                "profile/wkc.toml",
                "[wkc]\nobjective_flags=[\
                 {war=1,index=0,slot=3,textures=[{owner=1,texture='tex/first.ktx2'},{owner=0,texture='tex/none.ktx2'}]},\
                 {war=1,index=1,slot=4,textures=[{owner=1,texture='tex/first.ktx2'}]},\
                 {war=2,index=0,slot=5,textures=[{owner=1,texture='tex/first.ktx2'}]}]",
            )
            .with("tex/first.ktx2", Vec::<u8>::new())
            .with("tex/none.ktx2", Vec::<u8>::new());
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let content = FrontContent::empty(profile).unwrap();
        let profile = &content.profile;
        let slot = |slot| NonZeroU8::new(slot).unwrap();
        let texture = |asset: &str| Emblem::Texture(asset.into());
        let mut status = Status::default();
        assert!(status.emblems(profile, 10).is_empty());

        status.observe(
            &ServerMessage::WarObjectives {
                war: 1,
                owners: vec![
                    ObjectiveOwner { index: 0, owner: 1 },
                    ObjectiveOwner { index: 1, owner: 2 },
                ],
            },
            0.0,
            &content,
        );
        assert_eq!(
            status.emblems(profile, 10),
            [(slot(3), texture("tex/first.ktx2")), (slot(4), Emblem::Hidden)]
        );
        assert!(status.emblems(profile, 20).is_empty());

        let change = |index, owner| ServerMessage::WarObjectiveChange { war: 1, index, owner };
        status.observe(&change(0, 0), 0.0, &content);
        assert_eq!(
            status.emblems(profile, 10),
            [(slot(3), texture("tex/none.ktx2")), (slot(4), Emblem::Hidden)]
        );

        let zone = ServerMessage::ZoneChange {
            zone: 10,
            position: [0.0; 3],
            heading: 0.0,
        };
        status.observe(&zone, 0.0, &content);
        assert!(status.emblems(profile, 10).is_empty());
        status.observe(&change(1, 1), 0.0, &content);
        assert_eq!(
            status.emblems(profile, 10),
            [(slot(4), texture("tex/first.ktx2"))]
        );
    }
}
