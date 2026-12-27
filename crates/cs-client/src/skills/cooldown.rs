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
    /// Where the entry's count began: an own cast's own fire (SKC-060, Q-2377), else the message that started it.
    start: f64,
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

/// SKC-040, SKC-060 (Q-2377): an own cast whose entry started at its own fire on the client's clock and that no
/// `SkillFire` has confirmed yet: its request's `seq`, and its cast id once the server named it.
#[derive(Debug, Clone, Copy)]
struct OwnFire {
    key: Key,
    skill: u32,
    seq: Option<u16>,
    cast: Option<u32>,
    start: f64,
}

/// SKC-040, SKC-060 (Q-2377): what the client knows of an own cast when it fires on its own clock.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnCast {
    pub skill: u32,
    pub seq: Option<u16>,
    pub cast: Option<u32>,
    /// The fire on the client's clock: the key's frame for an instant skill, that frame plus the cast time otherwise.
    pub start: f64,
    /// The cooldown of the skill's row or rule (SKS-037's `c`), in seconds.
    pub cooldown: f32,
}

/// An own fire no confirmation came for is forgotten after this long.
const OWN_FIRE_KEPT: f64 = 65.0;

#[derive(Debug, Default)]
pub(crate) struct Cooldowns {
    timers: BTreeMap<Key, Timer>,
    flashes: BTreeMap<Key, Flash>,
    global: Option<(u32, Timer)>,
    own: Vec<OwnFire>,
    rendered: u64,
}

/// SKS-037, SKC-040: a cooldown of `seconds` rounded up to a whole tick at `tick_rate`. `skills.cooldown_tolerance`
/// is the server's alone: the client takes nothing off (Q-2381).
fn reuse_time(tick_rate: u16) -> impl Fn(f32) -> f64 {
    let hz = f64::from(tick_rate.max(1));
    move |seconds: f32| f64::from((seconds * hz as f32).ceil()) / hz
}

impl Cooldowns {
    /// SKC-040, SKC-060 (Q-2377): the own cast `fire` fired on the client's clock: its entry (and the global
    /// cooldown) starts at its fire with the cooldown of its row or rule, before any `SkillFire` confirms it.
    pub(crate) fn start_own(
        &mut self,
        fire: OwnCast,
        skill_group: impl Fn(u32) -> Option<u32>,
        profile: &Profile,
        tick_rate: u16,
        now: f64,
    ) {
        let duration = reuse_time(tick_rate);
        let key = skill_group(fire.skill).map_or(Key::Skill(fire.skill), Key::Group);
        self.own.retain(|own| own.key != key);
        let reuse = duration(fire.cooldown);
        if reuse > 0.0 {
            let shown_on = (!Settings::from_profile(profile).cooldown_per_group).then_some(fire.skill);
            self.set_from(key, fire.start, reuse, reuse, now, shown_on);
        }
        self.start_global(fire.skill, fire.start, &duration, profile);
        self.own.push(OwnFire {
            key,
            skill: fire.skill,
            seq: fire.seq,
            cast: fire.cast,
            start: fire.start,
        });
    }

    fn start_global(&mut self, skill: u32, start: f64, duration: &impl Fn(f32) -> f64, profile: &Profile) {
        let global = duration(profile.float("skills.global_cooldown").unwrap_or_default() as f32);
        self.global = (global > 0.0).then_some((
            skill,
            Timer {
                start,
                end: start + global,
                total: global,
                shown_on: None,
            },
        ));
    }

    /// The unconfirmed own fire a message naming `seq` or `cast` (and `skill`, when given) is about.
    fn own_fire(&self, skill: Option<u32>, seq: Option<u16>, cast: Option<u32>) -> Option<usize> {
        self.own.iter().position(|own| {
            skill.is_none_or(|skill| own.skill == skill)
                && (seq.is_some() && own.seq == seq || cast.is_some() && own.cast == cast)
        })
    }

    /// SKC-060 (Q-2377): a failure or an interruption of an unconfirmed own fire removes its entry, and the global
    /// cooldown it started.
    fn drop_own(&mut self, index: usize) {
        let own = self.own.remove(index);
        if self
            .timers
            .get(&own.key)
            .is_some_and(|timer| timer.start == own.start)
        {
            self.timers.remove(&own.key);
        }
        if self
            .global
            .is_some_and(|(skill, timer)| skill == own.skill && timer.start == own.start)
        {
            self.global = None;
        }
    }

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
        let duration = reuse_time(tick_rate);
        match message {
            ServerMessage::SkillCastStart {
                caster,
                cast,
                skill,
                seq: Some(seq),
                ..
            } if Some(*caster) == own => {
                if let Some(fire) = self
                    .own_fire(Some(*skill), Some(*seq), None)
                    .and_then(|index| self.own.get_mut(index))
                {
                    fire.cast = Some(*cast);
                }
            }
            ServerMessage::SkillFire {
                caster,
                skill,
                cooldown: Some(seconds),
                seq,
                cast,
                ..
            } if Some(*caster) == own => {
                let reuse = duration(*seconds);
                // SKC-060 (Q-2377): the confirmation of an own fire sets the length it carries and leaves the start.
                if let Some(index) = self.own_fire(Some(*skill), *seq, Some(*cast)) {
                    let fire = self.own.remove(index);
                    let shown_on = self.timers.get(&fire.key).map_or_else(
                        || (!Settings::from_profile(profile).cooldown_per_group).then_some(*skill),
                        |timer| timer.shown_on,
                    );
                    self.set_from(fire.key, fire.start, reuse, reuse, now, shown_on);
                    return;
                }
                let shown_on = (!Settings::from_profile(profile).cooldown_per_group).then_some(*skill);
                let key = skill_group(*skill).map_or(Key::Skill(*skill), Key::Group);
                self.set(key, reuse, reuse, now, shown_on);
                self.start_global(*skill, now, &duration, profile);
            }
            ServerMessage::SkillFire {
                caster,
                skill,
                seq,
                cast,
                ..
            } if Some(*caster) == own => {
                // A confirmation carrying no cooldown started none on the server (SKS-037): the own fire's entry and
                // global cooldown go.
                if let Some(index) = self.own_fire(Some(*skill), *seq, Some(*cast)) {
                    self.drop_own(index);
                }
            }
            ServerMessage::SkillFailed {
                seq,
                cast,
                skill,
                caster,
                ..
            } if caster.is_none_or(|caster| Some(caster) == own) => {
                if let Some(index) = self.own_fire(Some(*skill), *seq, *cast) {
                    self.drop_own(index);
                }
            }
            ServerMessage::SkillInterrupted { caster, cast, .. } if Some(*caster) == own => {
                if let Some(index) = self.own_fire(None, None, Some(*cast)) {
                    self.drop_own(index);
                }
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
                    // The server already sends the remaining tick count as seconds in a snapshot; the client takes no
                    // tolerance off (Q-2381).
                    let remaining = (f64::from(entry.remaining) * hz).round() / hz;
                    self.set(key, remaining, duration(entry.total), now, None);
                }
            }
            _ => {}
        }
    }

    fn set(&mut self, key: Key, remaining: f64, total: f64, now: f64, shown_on: Option<u32>) {
        self.set_from(key, now, remaining, total, now, shown_on);
    }

    /// The entry of `key` counting from `start`, `remaining` seconds from there; none when it has already ended at
    /// `now`.
    fn set_from(
        &mut self,
        key: Key,
        start: f64,
        remaining: f64,
        total: f64,
        now: f64,
        shown_on: Option<u32>,
    ) {
        self.flashes.remove(&key);
        if remaining.is_finite() && remaining > 0.0 && start + remaining > now {
            self.timers.insert(
                key,
                Timer {
                    start,
                    end: start + remaining,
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
        self.own.retain(|own| now - own.start < OWN_FIRE_KEPT);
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
        let share = self.pie_share(skill, row, style.now);
        if let Some(share) = share {
            style.pie(list, rect, share);
        }
        share.is_some()
    }

    /// SKC-060, SKC-061: the covered share of `skill`'s pie at `now`, if it shows one.
    fn pie_share(&self, skill: u32, row: RowRef<'_>, now: f64) -> Option<f32> {
        skill_keys(skill, row)
            .into_iter()
            .flatten()
            .filter_map(|key| self.timers.get(&key).copied())
            .filter(|timer| timer.shown_on.is_none_or(|id| id == skill))
            .chain(self.global_for(skill, row))
            .filter(|timer| timer.end > now)
            .max_by(|a, b| a.end.total_cmp(&b.end))
            .map(|timer| timer.share(now))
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
    /// SKS-037, SKC-040 (Q-2381): a background fire's entry and the global cooldown run their full ticks; the client
    /// takes `skills.cooldown_tolerance` off neither.
    fn t_tst_044_q_2381_global_reuse_from_background_fire_takes_no_tolerance_off()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='reuse-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with(
                "profile/skills.toml",
                "global_cooldown=0.411\ncooldown_tolerance=0.06",
            )
            // SKC-090: a profile with a skills file supplies the class offer in its default language.
            .with("strings/en/skills.toml", "skills.class.offer='Change class?'");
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
        assert_eq!(cooldowns.active(1, background, 0.299), (true, false, false));
        assert_eq!(cooldowns.active(1, background, 0.3), (false, false, false));
        assert_eq!(cooldowns.active(2, main, 0.449), (false, false, true));
        assert_eq!(cooldowns.active(2, main, 0.45), (false, false, false));
        Ok(())
    }

    /// SKC-060, SKC-061 (Q-2377): an own fire's pie starts at the press, full there; the confirming `SkillFire` a
    /// few frames later sets its length and leaves its start; a failure of the cast removes it.
    #[test]
    fn skc_060_q_2377_the_own_pie_starts_at_the_press() -> Result<(), Box<dyn std::error::Error>> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='own-fire-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with("profile/skills.toml", "cooldown_tolerance=0")
            .with("strings/en/skills.toml", "skills.class.offer='Change class?'");
        let profile = Profile::load(&source, &profile_schema()?, &engine_tables()?)?;
        let schema = Schema::from_toml("column=[{name='id',type='u32',key=true}]")?;
        let mut table = TableBuilder::new(&schema);
        assert!(table.push_row(RowInput::new(()).with("id", 1u32)));
        let table = Table::from_bytes(table.finish(&NoResolver)?.bytes())?;
        let row = table.get(1u32).ok_or("missing cooldown fixture skill")?;
        let press = OwnCast {
            skill: 1,
            seq: Some(1),
            cast: None,
            start: 10.0,
            cooldown: 1.0,
        };
        let fire = |cooldown| ServerMessage::SkillFire {
            caster: 1,
            cast: 40,
            skill: 1,
            target: None,
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(1),
            cooldown: Some(cooldown),
        };
        let near =
            |share: Option<f32>, expected: f32| share.is_some_and(|share| (share - expected).abs() < 1e-4);
        let mut cooldowns = Cooldowns::default();
        cooldowns.start_own(press, |_| None, &profile, 20, 10.0);
        assert!(near(cooldowns.pie_share(1, row, 10.0), 1.0));
        assert!(near(cooldowns.pie_share(1, row, 10.1), 0.9));
        cooldowns.observe(&fire(2.0), Some(1), |_| None, &profile, 20, 10.2);
        assert!(
            near(cooldowns.pie_share(1, row, 10.2), 0.9),
            "2 s counted from the press"
        );
        assert_eq!(cooldowns.active(1, row, 11.95), (true, false, false));
        assert_eq!(cooldowns.active(1, row, 12.0), (false, false, false));
        let failed = ServerMessage::SkillFailed {
            seq: Some(2),
            cast: None,
            skill: 1,
            code: crate::session::skills::SkillCode::NotAllowed,
            detail: None,
            caster: None,
        };
        let mut cooldowns = Cooldowns::default();
        cooldowns.start_own(
            OwnCast {
                seq: Some(2),
                ..press
            },
            |_| None,
            &profile,
            20,
            10.0,
        );
        assert!(near(cooldowns.pie_share(1, row, 10.1), 0.9));
        cooldowns.observe(&failed, Some(1), |_| None, &profile, 20, 10.1);
        assert_eq!(cooldowns.pie_share(1, row, 10.1), None);
        assert_eq!(cooldowns.active(1, row, 10.1), (false, false, false));
        Ok(())
    }

    /// SKC-040, SKC-061 (Q-2381): under a 0.1 s `skills.cooldown_tolerance` an own fire's pie covers the full
    /// ⌈20 × cooldown⌉ ticks, from full at the press to its end.
    #[test]
    fn skc_040_q_2381_the_own_pie_runs_the_full_cooldown_whatever_the_tolerance()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='own-fire-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with("profile/skills.toml", "cooldown_tolerance=0.1")
            .with("strings/en/skills.toml", "skills.class.offer='Change class?'");
        let profile = Profile::load(&source, &profile_schema()?, &engine_tables()?)?;
        let schema = Schema::from_toml("column=[{name='id',type='u32',key=true}]")?;
        let mut table = TableBuilder::new(&schema);
        assert!(table.push_row(RowInput::new(()).with("id", 1u32)));
        let table = Table::from_bytes(table.finish(&NoResolver)?.bytes())?;
        let row = table.get(1u32).ok_or("missing cooldown fixture skill")?;
        let press = OwnCast {
            skill: 1,
            seq: Some(1),
            cast: None,
            start: 10.0,
            // ⌈20 × 0.96⌉ = 20 ticks: 1 s.
            cooldown: 0.96,
        };
        let mut cooldowns = Cooldowns::default();
        cooldowns.start_own(press, |_| None, &profile, 20, 10.0);
        let share = |now| cooldowns.pie_share(1, row, now);
        assert!(share(10.0).is_some_and(|share| (share - 1.0).abs() < 1e-4));
        assert!(
            share(10.5).is_some_and(|share| (share - 0.5).abs() < 1e-4),
            "{:?}",
            share(10.5)
        );
        assert!(
            share(10.95).is_some_and(|share| (share - 0.05).abs() < 1e-4),
            "{:?}",
            share(10.95)
        );
        assert_eq!(cooldowns.active(1, row, 10.95), (true, false, false));
        assert_eq!(share(11.0), None);
        assert_eq!(cooldowns.active(1, row, 11.0), (false, false, false));
        Ok(())
    }
}
