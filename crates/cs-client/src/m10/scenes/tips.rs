//! Windowless level and quest tips (BLC-030 to BLC-033).

use std::collections::{BTreeSet, VecDeque};

use cs_formats::{
    layout::Font,
    table::{KeyRef, RowRef, Value},
};
use cs_ui::{
    draw::UiDrawList,
    text::{TextDraw, TextMetrics},
};

use crate::{front::FrontRuntime, session::npc::QuestRecord};

const SEEN: &str = "state.tips_seen";
const SEEN_LIMIT: usize = 4096;
const QUEUE_LIMIT: usize = 64;

#[derive(Debug)]
struct Tip {
    id: u32,
    text: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    entry_level: Option<u16>,
    seen: VecDeque<u32>,
    seen_ids: BTreeSet<u32>,
    staged: Vec<Tip>,
    staged_ids: BTreeSet<u32>,
    skip_staged_display: usize,
    queue: VecDeque<Tip>,
    elapsed: f64,
    last_visible: Option<f64>,
}

impl State {
    fn mark(&mut self, id: u32) -> bool {
        if !self.seen_ids.insert(id) {
            return false;
        }
        self.seen.push_back(id);
        if self.seen.len() > SEEN_LIMIT
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_ids.remove(&old);
        }
        true
    }

    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.skip_staged_display = self.staged.len();
        self.elapsed = 0.0;
        self.last_visible = None;
    }
}

fn bounds(row: RowRef<'_>, key: &str) -> Option<(u64, u64)> {
    let Value::List(values) = row.get(key)? else {
        return None;
    };
    let [Value::UInt(low), Value::UInt(high)] = values.as_slice() else {
        return None;
    };
    Some((*low, *high))
}

impl FrontRuntime {
    pub(super) fn enter_tips(&mut self, level: u16) {
        self.nqp.tips.entry_level = Some(level);
        self.load_seen_tips();
    }

    fn tips_enabled(&self) -> bool {
        self.content.profile.bool("blc.tips.enabled").unwrap_or(true)
    }

    fn load_seen_tips(&mut self) {
        if !self.settings.store.character_ready() {
            return;
        }
        let Some(level) = self.nqp.tips.entry_level.take() else {
            return;
        };
        let ids = self
            .settings
            .store
            .effective(SEEN)
            .and_then(|setting| setting.value.as_array())
            .into_iter()
            .flatten()
            .filter_map(|value| u32::try_from(value.as_integer()?).ok());
        let state = &mut self.nqp.tips;
        for id in ids {
            state.mark(id);
        }
        let mut changed = false;
        if let Some(table) = self.content.tables.get("tips") {
            for row in table.rows() {
                if bounds(row, "levels").is_some_and(|(_, high)| high < u64::from(level))
                    && let KeyRef::U32(id) = row.key()
                {
                    changed |= state.mark(id);
                }
            }
        }
        let first_visible = std::mem::take(&mut state.skip_staged_display);
        for (index, tip) in std::mem::take(&mut state.staged).into_iter().enumerate() {
            if state.mark(tip.id) {
                changed = true;
                if index >= first_visible && state.queue.len() < QUEUE_LIMIT {
                    state.queue.push_back(tip);
                }
            }
        }
        state.staged_ids.clear();
        if changed {
            self.save_seen_tips();
        }
    }

    fn save_seen_tips(&mut self) {
        let ids = self
            .nqp
            .tips
            .seen
            .iter()
            .copied()
            .map(i64::from)
            .map(toml::Value::Integer)
            .collect();
        if let Err(error) = self.settings.store.commit(SEEN, toml::Value::Array(ids)) {
            tracing::warn!(%error, "seen tips could not be saved");
        }
    }

    pub(in crate::front) fn check_tips(&mut self, quest: Option<(&QuestRecord, bool)>) {
        if !self.tips_enabled() {
            return;
        }
        let Some(player) = &self.player else { return };
        let level = u64::from(player.character.summary.level);
        let experience = player.character.experience;
        self.load_seen_tips();
        let Some(table) = self.content.tables.get("tips") else {
            return;
        };
        let mut matches = Vec::new();
        for row in table.rows() {
            let KeyRef::U32(id) = row.key() else { continue };
            if self.nqp.tips.seen_ids.contains(&id) || self.nqp.tips.staged_ids.contains(&id) {
                continue;
            }
            let Some((low, high)) = bounds(row, "levels") else {
                continue;
            };
            if low > level {
                // BLC-032: the walk stops at the first tip whose lower level is above the player's.
                break;
            }
            let requirement = row.get("quest").filter(|value| !matches!(value, Value::Null));
            if high < level
                || !bounds(row, "experience").is_some_and(|(lo, hi)| (lo..=hi).contains(&experience))
            {
                continue;
            }
            if let Some(requirement) = requirement {
                let Some((record, deleted)) = quest else { continue };
                let Some(fields) = requirement.record_fields() else {
                    continue;
                };
                let mut required_quest = None;
                let mut status = None;
                for (name, value) in fields {
                    match (name, value) {
                        ("quest", Value::UInt(id)) => required_quest = Some(*id),
                        ("status", Value::Enum { name, .. }) => status = Some(*name),
                        _ => {}
                    }
                }
                use crate::session::npc::QuestStatus;
                let current = if deleted {
                    "none"
                } else {
                    match record.status {
                        QuestStatus::Available => "available",
                        QuestStatus::Active => "active",
                        QuestStatus::Done => "done",
                        QuestStatus::Ready => "ready",
                    }
                };
                if required_quest != Some(u64::from(record.quest)) || status != Some(current) {
                    continue;
                }
            }
            let Some(Value::Text(title)) = row.get("title") else {
                continue;
            };
            let mut text = vec![self.nqp_text(title, &[])];
            if let Some(Value::List(lines)) = row.get("lines") {
                text.extend(lines.into_iter().filter_map(|line| match line {
                    Value::Text(id) => Some(self.nqp_text(id, &[])),
                    _ => None,
                }));
            }
            matches.push(Tip { id, text });
        }
        let state = &mut self.nqp.tips;
        if state.entry_level.is_some() {
            state.staged_ids.extend(matches.iter().map(|tip| tip.id));
            state.staged.extend(matches);
        } else if !matches.is_empty() {
            for tip in matches {
                if state.mark(tip.id) && state.queue.len() < QUEUE_LIMIT {
                    state.queue.push_back(tip);
                }
            }
            self.save_seen_tips();
        }
    }

    pub(super) fn advance_tips(&mut self) {
        self.load_seen_tips();
        let paused = self.nqp_story_running();
        let total: f64 = self.tip_times().into_iter().sum();
        let state = &mut self.nqp.tips;
        if paused || state.queue.is_empty() {
            state.last_visible = None;
            return;
        }
        if let Some(last) = state.last_visible.replace(self.time.now) {
            state.elapsed += self.time.now - last;
            if state.elapsed + 1e-9 >= total {
                state.queue.pop_front();
                state.elapsed = 0.0;
                if state.queue.is_empty() {
                    state.last_visible = None;
                }
            }
        }
    }

    fn tip_times(&self) -> [f64; 3] {
        [
            ("blc.tips.fade_in", 0.5),
            ("blc.tips.hold", 3.5),
            ("blc.tips.fade_out", 1.0),
        ]
        .map(|(key, default)| self.content.profile.float(key).unwrap_or(default))
    }

    /// Identifies tips still awaiting or receiving HUD presentation in a headless session.
    #[cfg(feature = "dev-plaintext")]
    pub fn queued_tip_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.nqp.tips.queue.iter().map(|tip| tip.id)
    }

    /// Identifies the currently visible tip in a headless session.
    #[cfg(feature = "dev-plaintext")]
    pub fn visible_tip(&self) -> Option<u32> {
        let tip = self.nqp.tips.queue.front()?;
        self.tip_alpha().filter(|alpha| *alpha > 0.0).map(|_| tip.id)
    }

    fn tip_alpha(&self) -> Option<f64> {
        if self.nqp_story_running() || !self.tips_enabled() {
            return None;
        }
        let [fade_in, hold, fade_out] = self.tip_times();
        let age = self.nqp.tips.elapsed;
        let alpha = if age < fade_in {
            age / fade_in
        } else if age < fade_in + hold {
            1.0
        } else if fade_out > 0.0 {
            (1.0 - (age - fade_in - hold) / fade_out).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some(alpha)
    }

    pub(in crate::front) fn draw_tips(&mut self, list: &mut UiDrawList) {
        let Some(tip) = self.nqp.tips.queue.front() else {
            return;
        };
        let Some(alpha) = self.tip_alpha() else {
            return;
        };
        let profile = &self.content.profile;
        let int = |key, default| profile.int(key).unwrap_or(default);
        let colour = super::story::scale_alpha(int("blc.tips.colour", 0xffff_ff00) as u32, alpha);
        let scale = self.ui.windows.scale().factor() as f32;
        let [width, _] = self.ui.windows.viewport();
        let y = int("blc.tips.y", 200) as f32;
        let first_gap = int("blc.tips.first_gap", 45) as f32;
        let line_gap = int("blc.tips.line_gap", 25) as f32;
        let role = profile.str("blc.tips.role").unwrap_or("banner");
        let start = list.quads.len();
        let mut draw = self.controls.text_frame(list);
        for (index, text) in tip.text.iter().enumerate() {
            let title = index == 0;
            let font = Font {
                role: role.into(),
                size: if title {
                    profile.float("blc.tips.title_size").unwrap_or(28.0) as f32
                } else {
                    profile.float("blc.tips.line_size").unwrap_or(18.0) as f32
                },
                bold: title,
                italic: false,
            };
            let width_text = draw.measure(&font, scale, text).width;
            let offset = if title {
                0.0
            } else {
                first_gap + (index - 1) as f32 * line_gap
            };
            if let Err(error) = draw.draw(
                &font,
                scale,
                text,
                TextDraw {
                    origin: [(width as f32 - width_text) * 0.5, (y + offset) * scale],
                    colour,
                    ..TextDraw::default()
                },
            ) {
                tracing::warn!(%error, "tip text could not be drawn");
            }
        }
        let added = list.quads.len() - start;
        list.quads.rotate_right(added);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // BLC-031: the seen list keeps ids the table does not have, never exceeds its bound, and
    // drops the oldest first.
    #[test]
    fn blc_031_seen_list_is_bounded_and_drops_the_oldest_first() {
        let mut state = State::default();
        for id in 0..SEEN_LIMIT as u32 {
            assert!(state.mark(id + 1_000_000));
        }
        assert!(!state.mark(1_000_000));
        assert_eq!(state.seen.len(), SEEN_LIMIT);
        assert!(state.mark(7));
        assert_eq!(state.seen.len(), SEEN_LIMIT);
        assert_eq!(state.seen_ids.len(), SEEN_LIMIT);
        assert_eq!(state.seen.front(), Some(&1_000_001));
        assert_eq!(state.seen.back(), Some(&7));
        assert!(!state.seen_ids.contains(&1_000_000));
        // A dropped id is unseen again.
        assert!(state.mark(1_000_000));
        assert_eq!(state.seen.front(), Some(&1_000_002));
    }

    // BLC-060: `state.tips_seen` is SET-015's character list of at most 4,096 u32 ids.
    #[test]
    fn blc_060_tips_seen_is_a_character_list_of_4096_ids() {
        use cs_profile::{
            Profile,
            engine::{engine_tables, profile_schema},
            settings_schema::{Scope, SettingType, schema},
        };
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let settings = schema(&profile);
        let seen = &settings[SEEN];
        assert_eq!(seen.scope, Scope::Character);
        assert_eq!(
            seen.ty,
            SettingType::IdList {
                max_items: SEEN_LIMIT
            }
        );
        assert_eq!(seen.default, Some(toml::Value::Array(Vec::new())));
        assert!(seen.remembered);
        let ids = |count: usize, id: i64| toml::Value::Array(vec![toml::Value::Integer(id); count]);
        assert!(seen.ty.accepts(&ids(4096, i64::from(u32::MAX))));
        assert!(!seen.ty.accepts(&ids(4097, 1)));
        assert!(!seen.ty.accepts(&ids(1, -1)));
        assert!(!seen.ty.accepts(&ids(1, i64::from(u32::MAX) + 1)));
    }
}
