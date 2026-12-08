//! Cooldown display and ready feedback (SKC-060–064).

use std::{collections::BTreeMap, f32::consts::TAU};

use cs_formats::table::{KeyRef, RowRef, Value};
use cs_profile::{
    Profile,
    engine::skills_ui::{CooldownShape, Options, Settings},
};
use cs_ui::{
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    tree::UiTree,
};

use super::window::SkillWindow;
use crate::{
    items::{core::Data, hotkey::skill_row},
    session::messages::{CooldownKey, EntityId, ServerMessage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Skill(u32),
    Group(u32),
}

pub(crate) fn group(row: RowRef<'_>) -> Option<u32> {
    match row.get("cooldown_group") {
        Some(Value::UInt(group)) => u32::try_from(group).ok().filter(|&group| group != 0),
        _ => None,
    }
}

fn main_skill(row: RowRef<'_>) -> bool {
    crate::items::hotkey::column_name(row.get("cast_slot")) != Some("background")
}

#[derive(Debug, Clone, Copy)]
struct Timer {
    end: f64,
    total: f64,
    shown_on: Option<u32>,
}

impl Timer {
    fn share(self, now: f64) -> f32 {
        ((self.end - now) / self.total).clamp(0.0, 1.0) as f32
    }
}

#[derive(Debug, Clone, Copy)]
struct Flash {
    started: f64,
    frame: u64,
    shown_on: Option<u32>,
}

#[derive(Debug, Default)]
pub(crate) struct Cooldowns {
    timers: BTreeMap<Key, Timer>,
    flashes: BTreeMap<Key, Flash>,
    global: Option<(u32, Timer)>,
    rendered: u64,
}

impl Cooldowns {
    pub(crate) fn observe(
        &mut self,
        message: &ServerMessage,
        own: Option<EntityId>,
        skill_group: impl Fn(u32) -> Option<u32>,
        profile: &Profile,
        tick_rate: u16,
        now: f64,
    ) {
        let hz = f64::from(tick_rate.max(1));
        // SKS-037 rounds duration up to a whole tick before checking the tolerance.
        let tolerance = profile.float("skills.cooldown_tolerance").unwrap_or_default();
        let grace_ticks = (tolerance * hz).floor();
        let duration = |seconds: f32| (f64::from((seconds * hz as f32).ceil()) - grace_ticks) / hz;
        match message {
            ServerMessage::SkillFire {
                caster,
                skill,
                cooldown: Some(seconds),
                ..
            } if Some(*caster) == own => {
                let shown_on = (!Settings::from_profile(profile).cooldown_per_group).then_some(*skill);
                let reuse = duration(*seconds);
                let key = skill_group(*skill).map_or(Key::Skill(*skill), Key::Group);
                self.set(key, reuse, reuse, now, shown_on);
                let global = duration(profile.float("skills.global_cooldown").unwrap_or_default() as f32);
                self.global = (global > 0.0).then_some((
                    *skill,
                    Timer {
                        end: now + global,
                        total: global,
                        shown_on: None,
                    },
                ));
            }
            ServerMessage::Cooldowns { full, entries } => {
                if *full {
                    self.timers.clear();
                    self.flashes.clear();
                }
                for entry in entries {
                    let key = match entry.key {
                        CooldownKey::Skill => Key::Skill(entry.id),
                        CooldownKey::Group => Key::Group(entry.id),
                    };
                    // The server already sends the remaining tick count as seconds in a snapshot.
                    let remaining = ((f64::from(entry.remaining) * hz).round() - grace_ticks) / hz;
                    self.set(key, remaining, duration(entry.total), now, None);
                }
            }
            _ => {}
        }
    }

    fn set(&mut self, key: Key, remaining: f64, total: f64, now: f64, shown_on: Option<u32>) {
        self.flashes.remove(&key);
        if remaining.is_finite() && remaining > 0.0 {
            self.timers.insert(
                key,
                Timer {
                    end: now + remaining,
                    shown_on,
                    total: if total.is_finite() && total > 0.0 {
                        total
                    } else {
                        remaining
                    },
                },
            );
        } else {
            self.timers.remove(&key);
        }
    }

    pub(crate) fn tick(&mut self, profile: &Profile, options: &Options, now: f64) -> usize {
        let step = Settings::from_profile(profile).flash_frame_time;
        self.flashes
            .retain(|_, flash| flash_index(*flash, step, now, self.rendered) < options.flash_frames.len());
        let mut ready = 0;
        self.timers.retain(|key, timer| {
            if now < timer.end {
                return true;
            }
            ready += 1;
            if !options.flash_frames.is_empty() {
                self.flashes.insert(
                    *key,
                    Flash {
                        started: now,
                        frame: self.rendered,
                        shown_on: timer.shown_on,
                    },
                );
            }
            false
        });
        ready
    }

    pub(crate) fn rendered(&mut self) {
        self.rendered = self.rendered.saturating_add(1);
    }

    pub(crate) fn draw(&self, style: &Style, row: RowRef<'_>, rect: [f32; 4], list: &mut UiDrawList) {
        let KeyRef::U32(skill) = row.key() else {
            return;
        };
        if self.draw_pie(style, skill, row, rect, list) {
            return;
        }
        if let Some(flash) = skill_keys(skill, row)
            .into_iter()
            .flatten()
            .filter_map(|key| self.flashes.get(&key))
            .filter(|flash| flash.shown_on.is_none_or(|id| id == skill))
            .max_by(|a, b| a.started.total_cmp(&b.started))
            && let Some(frame) =
                style
                    .options
                    .flash_frames
                    .get(flash_index(*flash, style.step, style.now, self.rendered))
        {
            super::hotbar::draw_texture(list, frame, rect, style.alpha << 24 | 0x00ff_ffff);
        }
    }

    pub(crate) fn draw_window(
        &self,
        window: &SkillWindow,
        tree: &UiTree,
        data: &Data<'_>,
        now: f64,
        list: &mut UiDrawList,
    ) {
        if !window.settings.cooldown_pie {
            return;
        }
        let style = Style::new(data.profile, now);
        for (slot, skill) in window.visible_slots() {
            if tree.is_visible(slot)
                && let Some(node) = tree.node(slot)
                && let Some(row) = skill_row(data, skill)
            {
                self.draw_pie(&style, skill, row, node.rect.map(|coord| coord as f32), list);
            }
        }
    }

    pub(crate) fn active(&self, skill: u32, row: RowRef<'_>, now: f64) -> (bool, bool, bool) {
        let live = |key| self.timers.get(&key).is_some_and(|timer| timer.end > now);
        (
            live(Key::Skill(skill)),
            group(row).is_some_and(|group| live(Key::Group(group))),
            self.global_for(skill, row).is_some_and(|timer| timer.end > now),
        )
    }

    fn global_for(&self, skill: u32, row: RowRef<'_>) -> Option<Timer> {
        self.global
            .filter(|(fired, _)| *fired != skill && main_skill(row))
            .map(|(_, timer)| timer)
    }

    fn draw_pie(
        &self,
        style: &Style,
        skill: u32,
        row: RowRef<'_>,
        rect: [f32; 4],
        list: &mut UiDrawList,
    ) -> bool {
        let timer = skill_keys(skill, row)
            .into_iter()
            .flatten()
            .filter_map(|key| self.timers.get(&key).copied())
            .filter(|timer| timer.shown_on.is_none_or(|id| id == skill))
            .chain(self.global_for(skill, row))
            .filter(|timer| timer.end > style.now)
            .max_by(|a, b| a.end.total_cmp(&b.end));
        if let Some(timer) = timer {
            style.pie(list, rect, timer.share(style.now));
        }
        timer.is_some()
    }
}

fn skill_keys(skill: u32, row: RowRef<'_>) -> [Option<Key>; 2] {
    [Some(Key::Skill(skill)), group(row).map(Key::Group)]
}

fn flash_index(flash: Flash, step: f32, now: f64, rendered: u64) -> usize {
    if step > 0.0 {
        ((now - flash.started) / f64::from(step)) as usize
    } else {
        rendered.saturating_sub(flash.frame) as usize
    }
}

pub(crate) struct Style {
    options: Options,
    colour: u32,
    segments: u8,
    clockwise: bool,
    alpha: u32,
    step: f32,
    now: f64,
}

impl Style {
    pub(crate) fn new(profile: &Profile, now: f64) -> Self {
        let settings = Settings::from_profile(profile);
        Self {
            options: Options::from_profile(profile),
            colour: settings.cooldown_colour,
            segments: settings.cooldown_segments,
            clockwise: settings.cooldown_clockwise,
            alpha: (255.0 * settings.flash_alpha).round() as u32,
            step: settings.flash_frame_time,
            now,
        }
    }

    fn pie(&self, list: &mut UiDrawList, [left, top, right, bottom]: [f32; 4], share: f32) {
        let x = (right - left) / 2.0;
        let y = (bottom - top) / 2.0;
        let centre = [left + x, top + y];
        let radius = x.min(y);
        let point = |turn: f32| {
            let angle = turn * TAU;
            let (mut sin, cos) = angle.sin_cos();
            if !self.clockwise {
                sin = -sin;
            }
            let [dx, dy] = match self.options.cooldown_shape {
                CooldownShape::Fan => return [centre[0] + radius * sin, centre[1] - radius * cos],
                CooldownShape::Square if cos.abs() >= sin.abs() => {
                    [std::f32::consts::SQRT_2 * sin, -cos.signum()]
                }
                CooldownShape::Square => [sin.signum(), -std::f32::consts::SQRT_2 * cos],
            };
            [
                centre[0] + x * dx.clamp(-1.0, 1.0),
                centre[1] + y * dy.clamp(-1.0, 1.0),
            ]
        };
        let mut fan = (1..=self.segments).map(|segment| f32::from(segment) / f32::from(self.segments));
        let mut square = [0.125, 0.375, 0.5, 0.625, 0.875, 1.0].into_iter();
        let elapsed = 1.0 - share;
        let mut from = point(elapsed);
        let edges: &mut dyn Iterator<Item = f32> = match self.options.cooldown_shape {
            CooldownShape::Fan => &mut fan,
            CooldownShape::Square => &mut square,
        };
        for edge in edges.filter(|&edge| edge > elapsed) {
            let to = point(edge);
            list.quads.push(UiQuad {
                texture: UiTexture::SolidTriangle,
                rect: [centre[0], centre[1], from[0], from[1]],
                uv: [to[0], to[1], 0.0, 0.0],
                colour: self.colour,
                filter: UiFilter::Point,
            });
            from = to;
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{NoResolver, RowInput, Schema, Table, TableBuilder};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    use super::*;

    #[test]
    fn t_tst_044_global_reuse_from_background_fire_respects_tolerance()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='reuse-test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['skills']",
            )
            .with(
                "profile/skills.toml",
                "global_cooldown=0.411\ncooldown_tolerance=0.06",
            );
        let profile = Profile::load(&source, &profile_schema()?, &engine_tables()?)?;
        let schema = Schema::from_toml(
            "column=[{name='id',type='u32',key=true},\n\
            {name='cast_slot',type='enum',values=['main','background']}]",
        )?;
        let mut table = TableBuilder::new(&schema);
        assert!(table.push_row(RowInput::new(()).with("id", 1u32).with("cast_slot", "background")));
        assert!(table.push_row(RowInput::new(()).with("id", 2u32).with("cast_slot", "main")));
        let table = Table::from_bytes(table.finish(&NoResolver)?.bytes())?;
        let (Some(background), Some(main)) = (table.get(1u32), table.get(2u32)) else {
            return Err("missing cooldown fixture skills".into());
        };
        let fire = |skill, cooldown| ServerMessage::SkillFire {
            caster: 1,
            cast: skill,
            skill,
            target: Some(1),
            point: None,
            item: None,
            landing: 0.0,
            seq: None,
            cooldown,
        };
        let mut cooldowns = Cooldowns::default();
        cooldowns.observe(&fire(1, Some(0.261)), Some(1), |_| None, &profile, 20, 0.0);
        // A confirmation carrying no new cooldown leaves the previous global deadline alone.
        cooldowns.observe(&fire(2, None), Some(1), |_| None, &profile, 20, 0.1);
        assert_eq!(cooldowns.active(1, background, 0.249), (true, false, false));
        assert_eq!(cooldowns.active(1, background, 0.25), (false, false, false));
        assert_eq!(cooldowns.active(2, main, 0.399), (false, false, true));
        assert_eq!(cooldowns.active(2, main, 0.4), (false, false, false));
        Ok(())
    }
}
