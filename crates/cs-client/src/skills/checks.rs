//! Ordered client checks and aim selection (SKC-040–047).

mod rules;

use std::cell::OnceCell;

use cs_engine::RuleValue;
use cs_formats::{
    strings::format::Value as Text,
    table::{KeyPart, KeyRef, KeyTuple, RowRef, Value},
};
use cs_profile::engine::{
    hud::{HudSettings, HudString},
    items,
    skills_ui::{AimRetrigger, Check, Options, Rows, Settings, SkillString},
};
use cs_world::{
    entities::{Entity, Kind, Life},
    movement::{MovementWorld, Vec3},
};

use crate::{
    front::{
        FrontRuntime, item_runtime,
        pick::{PickScene, auto_attack_row_matches},
    },
    session::messages::{ClientMessage, EntityId, state_bits},
    world::client_trace::client_trace,
};

#[derive(Debug)]
pub(super) struct Trigger {
    pub skill: u32,
    pub target: Option<EntityId>,
    pub point: Option<Vec3>,
    pub status: Option<u32>,
    pub power: Option<u8>,
    pub item: Option<crate::items::inventory::Effect>,
    pub next_check: usize,
    /// Skips `known`, as the server skips it for a form chooser's skill (IXC-013, IXS-003).
    pub skip_known: bool,
    /// Aims at the own player without ground aiming or status picking, as a form chooser's skill is (IXC-013),
    /// which the server casts on the character itself (IXS-003).
    pub at_player: bool,
}

impl Trigger {
    pub fn new(skill: u32, target: Option<EntityId>) -> Self {
        Self {
            skill,
            target,
            point: None,
            status: None,
            power: None,
            item: None,
            next_check: 0,
            skip_known: false,
            at_player: false,
        }
    }
}

#[derive(Debug)]
pub(super) enum Picking {
    Ground(Trigger),
    Status(Trigger),
}

#[derive(Clone, Copy)]
pub(super) struct Skill<'a>(pub RowRef<'a>);

impl<'a> Skill<'a> {
    pub fn name(self, key: &str) -> Option<&'a str> {
        match self.0.get(key)? {
            Value::Text(id) | Value::Asset(id) => Some(id),
            value => crate::items::hotkey::column_name(Some(value)),
        }
    }

    pub fn number(self, key: &str) -> Option<u32> {
        number(self.0.get(key))
    }

    pub fn float(self, key: &str, default: f32) -> f32 {
        match self.0.get(key) {
            Some(Value::F32(value)) => value,
            Some(Value::F64(value)) => value as f32,
            _ => default,
        }
    }

    pub fn boolean(self, key: &str, default: bool) -> bool {
        match self.0.get(key) {
            Some(Value::Bool(value)) => value,
            _ => default,
        }
    }

    pub fn list(self, key: &str) -> impl Iterator<Item = Value<'a>> {
        match self.0.get(key) {
            Some(Value::List(values)) => Some(values),
            _ => None,
        }
        .into_iter()
        .flatten()
    }

    pub fn contains(self, key: &str, id: u32) -> bool {
        self.list(key).any(|value| number(Some(value)) == Some(id))
    }

    pub fn flag(self, name: &str) -> bool {
        matches!(self.0.get("flags"), Some(Value::Flags(values)) if values.contains(name))
    }

    pub fn main(self) -> bool {
        self.name("cast_slot") != Some("background")
    }

    pub fn id(self) -> u32 {
        match self.0.key() {
            KeyRef::U32(id) => id,
            _ => 0,
        }
    }
}

pub(super) fn number(value: Option<Value<'_>>) -> Option<u32> {
    match value? {
        Value::UInt(value) => u32::try_from(value).ok(),
        Value::Int(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

pub(super) enum Refusal {
    Code(SkillString),
    Rule {
        text: Option<String>,
        colour: Option<u32>,
    },
    Silent,
}

impl From<SkillString> for Refusal {
    fn from(code: SkillString) -> Self {
        Self::Code(code)
    }
}

impl FrontRuntime {
    pub(super) fn skill(&self, id: u32) -> Option<Skill<'_>> {
        self.content.tables.get("skills")?.get(KeyRef::U32(id)).map(Skill)
    }

    pub(crate) fn respawn_scroll_allowed(&self, skill: u32, rule: Option<&str>) -> bool {
        let Some(skill) = self.skill(skill).filter(|skill| skill.flag("usable_dead")) else {
            return false;
        };
        let Some(rule) = rule else { return true };
        let Some(context) = Context::new(self, skill) else {
            return false;
        };
        matches!(
            self.skill_rule(rule, || vec![
                context.character(context.own),
                context.rule_skill()
            ]),
            Some(RuleValue::Bool(true))
        )
    }

    /// SKC-045. Call when drawing a known skill's icon, using the current world copy.
    pub fn skill_light_check(&self, skill: u32) -> bool {
        let Some(skill) = self.skill(skill) else {
            return false;
        };
        let Some(context) = Context::new(self, skill) else {
            return false;
        };
        [
            Check::State,
            Check::Form,
            Check::Zone,
            Check::Mp,
            Check::Hp,
            Check::Weapon,
            Check::Item,
        ]
        .iter()
        .all(|check| context.simple(check, false).is_ok())
    }

    /// IXC-013: SKC-040's checks for a form chooser row's skill aimed at the own player, `known` skipped;
    /// a refusal prints its message. Aims that need a pick or the world geometry do not apply and refuse.
    pub(crate) fn form_choice_checks(&mut self, skill: u32) -> bool {
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        let mut trigger = Trigger::new(skill, own);
        trigger.skip_known = true;
        trigger.at_player = true;
        match self.run_skill_checks(&mut trigger, None) {
            Ok(()) => true,
            Err(CheckResult::Refused(refusal)) => {
                self.skill_refusal(skill, refusal);
                false
            }
            // Aimed at the player there is no ground aiming or status picking, and no aim point or other target
            // that needs the world geometry (SKC-043), so these cannot happen.
            Err(CheckResult::Geometry | CheckResult::Ground { .. } | CheckResult::Status) => false,
        }
    }

    pub(crate) fn cancel_skill_pick(&mut self) {
        if let Some(world) = &mut self.world_entities {
            world.skills.picking = None;
            world.targeting.aim = None;
        }
        self.input.world.skill_targeting = false;
        self.input.world.ground_aiming = false;
        self.cursor.set_targeting(false);
    }

    /// HUD-045 calls this on a right press on a buff instance while picking.
    pub fn pick_skill_status(&mut self, instance: u32) -> bool {
        let Some(world) = &self.world_entities else {
            return false;
        };
        if !self.input.world.skill_targeting || !matches!(world.skills.picking, Some(Picking::Status(_))) {
            return false;
        }
        let entry = world.skills.statuses.get(&instance);
        let id = if entry.is_none_or(|entry| {
            entry.total.is_none()
                || entry.remaining.is_none()
                || !entry
                    .skill
                    .and_then(|id| self.skill(id))
                    .is_some_and(|skill| skill.flag("extendable"))
        }) {
            Some(HudString::BuffNoContinuance)
        } else if entry.is_some_and(|entry| entry.extended) {
            Some(HudString::BuffHasContinuance)
        } else {
            None
        };
        if let Some(id) = id {
            let colour = HudSettings::from_profile(&self.content.profile).buffs_pick_colour;
            self.skill_line(id.id(), "", Some(colour));
        } else if let Some(world) = &mut self.world_entities
            && let Some(Picking::Status(mut trigger)) = world.skills.picking.take()
        {
            trigger.status = Some(instance);
            self.skill_target_picked();
            self.dispatch_skill_trigger(trigger, None);
        }
        true
    }

    /// Supplies HUD-045 hit rectangles in physical window pixels, in draw order.
    pub fn set_skill_status_regions(&mut self, regions: Vec<(u32, cs_formats::layout::Rect)>) {
        if let Some(world) = &mut self.world_entities {
            world.skills.status_regions = regions;
        }
    }

    pub(crate) fn skill_status_input(&mut self, frame: &mut cs_ui::UiFrame) {
        if !frame.input.right.press || !self.input.world.skill_targeting {
            return;
        }
        let Some(cursor) = frame.input.cursor else {
            return;
        };
        let instance = self.world_entities.as_ref().and_then(|world| {
            world
                .skills
                .status_regions
                .iter()
                .rev()
                .find_map(|&(id, rect)| cs_ui::placement::contains(rect, cursor).then_some(id))
        });
        if let Some(instance) = instance
            && self.pick_skill_status(instance)
        {
            frame.mouse_used = true;
        }
    }

    /// Party-window selection is distinct from the general world selection.
    pub fn set_skill_party_target(&mut self, target: Option<EntityId>) {
        if let Some(world) = &mut self.world_entities {
            world.skills.party_target = target;
        }
    }

    pub(crate) fn cancel_inactive_skill_pick(&mut self) {
        let picking = self
            .world_entities
            .as_ref()
            .and_then(|world| world.skills.picking.as_ref());
        let cancelled = match picking {
            Some(Picking::Ground(_)) => !self.input.world.ground_aiming,
            Some(Picking::Status(_)) => !self.input.world.skill_targeting,
            None => false,
        };
        if cancelled {
            self.cancel_skill_pick();
        }
    }

    pub(crate) fn advance_skill_checks(&mut self, geometry: &impl MovementWorld, scene: &mut impl PickScene) {
        self.cancel_inactive_skill_pick();
        // SKC-035 (Q-2385): auto-attack gone off for any cause, or a weapon change after which no `skills.auto_attack`
        // row matches, empties the queue before a cast's end could trigger it (switching on empties it at the switch).
        let queue_holds = self.skill_queue_open();
        let Some(world) = &mut self.world_entities else {
            return;
        };
        if !queue_holds {
            world.skills.empty_queue();
        }
        let mut triggers = std::mem::take(&mut world.skills.triggers);
        let ready = world
            .skills
            .take_ready_trigger(&world.store, &self.content.profile);
        // SKC-035 (Q-2319): a queued skill found cooling down at its turn is dropped without a message.
        if let Some(trigger) = ready.filter(|trigger| !self.skill_cooling_down(trigger.skill)) {
            triggers.push_front(trigger);
        }
        let Some(world) = &mut self.world_entities else {
            return;
        };
        if let Some(point) = world
            .targeting
            .aim
            .filter(|aim| aim.fixed_at.is_some())
            .and_then(|aim| aim.point)
            && matches!(world.skills.picking, Some(Picking::Ground(_)))
            && let Some(Picking::Ground(mut trigger)) = world.skills.picking.take()
        {
            trigger.point = Some(point);
            triggers.push_front(trigger);
        }
        for trigger in triggers {
            self.dispatch_skill_trigger(trigger, Some((geometry, scene)));
        }
    }

    /// SKC-035 (Q-2385): a queued skill goes off in place of auto-attack's next shot, so the queue is open only while
    /// auto-attack is on and a `skills.auto_attack` row matches the own player (SKS-039): with a melee weapon nothing
    /// is queued.
    fn skill_queue_open(&self) -> bool {
        self.world_auto_attack()
            && self
                .world_entities
                .as_ref()
                .is_some_and(|world| auto_attack_row_matches(&self.content, &world.store))
    }

    /// SKC-035 (Q-2565): for a use queued behind the own automatic cast (SKS-039), which goes to the server at once,
    /// the target its request names, resolved as SKC-041 resolves it at the end of the checks; `None` when the cast it
    /// waits behind is a pressed one, or when the skill still needs a ground point or a status picked, which the
    /// request cannot hold: those wait here and are triggered when the cast ends.
    fn held_skill_aim(&self, trigger: &Trigger) -> Option<Option<EntityId>> {
        let world = self.world_entities.as_ref()?;
        if !world.skills.automatic_busy(&world.store, &self.content.profile) {
            return None;
        }
        let skill = self.skill(trigger.skill)?;
        match skill.name("aim") {
            Some("ground") if trigger.point.is_none() => None,
            Some("own_status") if trigger.status.is_none() => None,
            Some("self" | "around_self" | "ground" | "own_status") => Some(None),
            _ => Some(Context::new(self, skill)?.target(trigger.target).ok().flatten()),
        }
    }

    /// SKC-035 (Q-2385): whether `skill` is the own main cast's (SKC-050), so a press of it is not queued again.
    fn casting_own_skill(&self, skill: u32) -> bool {
        let profile = &self.content.profile;
        self.world_entities
            .as_ref()
            .is_some_and(|world| world.skills.casting_own(skill, &world.store, profile))
    }

    /// Whether the skill `id` is cooling down (SKC-040's `cooldown` check).
    fn skill_cooling_down(&self, id: u32) -> bool {
        self.skill(id)
            .and_then(|skill| Context::new(self, skill))
            .is_some_and(|ctx| ctx.cooldown().is_some())
    }

    pub(super) fn dispatch_skill_trigger(
        &mut self,
        mut trigger: Trigger,
        geometry: Option<(&dyn MovementWorld, &dyn PickScene)>,
    ) {
        let picking = self
            .world_entities
            .as_ref()
            .and_then(|world| world.skills.picking.as_ref())
            .map(|picking| matches!(picking, Picking::Ground(_)));
        match picking {
            None => {}
            // SKC-044 (Q-2396): under `aim.retrigger = restart` a trigger while ground aiming runs its checks as if
            // there were no aiming. Refused before its targeting (SKC-041), it prints its message and aiming goes on;
            // otherwise aiming ends and the trigger goes on: a ground skill aims anew, any other goes to its
            // targeting, whose failure does not bring the aiming back.
            Some(true)
                if Options::from_profile(&self.content.profile).aim_retrigger == AimRetrigger::Restart =>
            {
                match self.run_checks(&mut trigger, geometry, true) {
                    Err(CheckResult::Geometry) => {
                        if let Some(world) = &mut self.world_entities {
                            world.skills.triggers.push_back(trigger);
                        }
                        return;
                    }
                    Err(CheckResult::Refused(refusal)) => {
                        client_trace!(
                            "skill",
                            "skill {} refused while aiming ({}); the aiming goes on",
                            trigger.skill,
                            refusal_note(&refusal)
                        );
                        #[cfg(feature = "dev")]
                        self.note_hotkey_skill("refused while aiming; the aiming goes on".into());
                        self.skill_refusal(trigger.skill, refusal);
                        return;
                    }
                    // Ground aiming and status picking start at the targeting, which this pass does not reach.
                    Ok(()) | Err(CheckResult::Ground { .. } | CheckResult::Status) => {
                        #[cfg(feature = "dev")]
                        self.note_hotkey_skill(
                            "a ground aim was pending; the press ends it and goes on".into(),
                        );
                        self.cancel_skill_pick();
                    }
                }
            }
            Some(_) => {
                client_trace!(
                    "skill",
                    "skill {} only cancels the skill pick under way",
                    trigger.skill
                );
                self.cancel_skill_pick();
                #[cfg(feature = "dev")]
                self.note_hotkey_skill("a skill pick was pending; the press cancelled it".into());
                return;
            }
        }
        if crate::world::client_trace::on() {
            crate::world::client_trace::watch_ammo(self.trace_skill_items(trigger.skill));
        }
        let checked = self.run_skill_checks(&mut trigger, geometry);
        client_trace!(
            "skill",
            "trigger skill {} target {:?} point {:?} (selected {:?}, item {}): {}",
            trigger.skill,
            trigger.target,
            trigger.point.map(|point| point.to_array()),
            self.world_entities.as_ref().and_then(|world| world.selected),
            trigger.item.is_some(),
            check_note(&checked)
        );
        #[cfg(feature = "dev")]
        self.note_hotkey_skill(check_note(&checked));
        match checked {
            Ok(()) => self.send_checked_skill(trigger),
            Err(CheckResult::Geometry) => {
                if let Some(world) = &mut self.world_entities {
                    world.skills.triggers.push_back(trigger);
                }
            }
            Err(CheckResult::Ground { effect, radius }) => {
                self.aim_at_ground(effect, radius);
                if let Some(world) = &mut self.world_entities {
                    world.skills.picking = Some(Picking::Ground(trigger));
                }
            }
            Err(CheckResult::Status) => {
                self.skill_feedback(trigger.skill, SkillString::Using);
                self.input.world.skill_targeting = true;
                self.cursor.set_targeting(true);
                if let Some(world) = &mut self.world_entities {
                    world.skills.picking = Some(Picking::Status(trigger));
                }
            }
            Err(CheckResult::Refused(refusal)) => {
                if trigger.point.is_some() {
                    self.cancel_skill_pick();
                }
                // SKC-035 (Q-2319, Q-2385): a main skill refused only as `busy` is queued for auto-attack's next shot
                // while a `skills.auto_attack` row matches, unless it is the skill being cast; otherwise, with a melee
                // weapon among others, it is refused as `busy`.
                if matches!(refusal, Refusal::Code(SkillString::Busy))
                    && trigger.item.is_none()
                    && self.skill_queue_open()
                    && Options::from_profile(&self.content.profile)
                        .queue_classes
                        .contains(&self.skill_class())
                    && !self.casting_own_skill(trigger.skill)
                    && self.skill(trigger.skill).is_some_and(|skill| {
                        skill.main()
                            && !skill.flag("no_queue")
                            && Context::new(self, skill).is_some_and(|ctx| ctx.cooldown().is_none())
                    })
                {
                    trigger.next_check = 0;
                    if let Some(target) = self.held_skill_aim(&trigger) {
                        // SKC-035, SKS-039 (Q-2565): behind the own automatic cast the use goes to the server at
                        // once, which holds it for the chain's next shot.
                        trigger.target = target;
                        #[cfg(feature = "dev")]
                        self.note_hotkey_skill("busy behind the shot; sent for the server to hold".into());
                        self.send_held_skill(trigger);
                    } else {
                        client_trace!(
                            "skill",
                            "skill {} target {:?} queued behind the cast under way (SKC-035)",
                            trigger.skill,
                            trigger.target
                        );
                        #[cfg(feature = "dev")]
                        self.note_hotkey_skill("refused as busy; queued behind the swing".into());
                        if let Some(world) = &mut self.world_entities {
                            world.skills.queue(trigger);
                        }
                    }
                } else {
                    client_trace!(
                        "skill",
                        "skill {} refused: {}",
                        trigger.skill,
                        refusal_note(&refusal)
                    );
                    self.skill_refusal(trigger.skill, refusal);
                }
            }
        }
    }

    /// The developer client trace: the items `skill` consumes or requires (its `item` and `require_item`).
    pub(crate) fn trace_skill_items(&self, skill: u32) -> Vec<u32> {
        self.skill(skill)
            .map(|skill| {
                [skill.number("item"), skill.number("require_item")]
                    .into_iter()
                    .flatten()
                    .filter(|&id| id != 0)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The developer client trace: how many of item `id` the player carries (ISV-034's carried places).
    pub(crate) fn trace_carried(&self, id: u32) -> u64 {
        let Some(hud) = &self.hud else { return 0 };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        super::hotbar::carried_count(&hud.items.core.copy, &data, id)
    }

    /// TST-050 (dev, a played sequence's notes): what a press of `skill` would do now, by the client's own checks (no
    /// zone geometry: a check that needs it says so), and whether its `known` check passes.
    #[cfg(feature = "dev")]
    pub(crate) fn skill_check_report(&self, skill: u32) -> String {
        let Some(row) = self.skill(skill) else {
            return format!("skill {skill}: not in the client's skill table");
        };
        let Some(ctx) = Context::new(self, row) else {
            return format!("skill {skill}: in the skill table; no own figure to check it against");
        };
        let target = match self.world_target() {
            Some(crate::world::pick::Selection::Entity(id)) => Some(id),
            _ => None,
        };
        let learned = if ctx.known() {
            "learned"
        } else {
            "not learned with the character's class, level and skill points"
        };
        let mut trigger = Trigger::new(skill, target);
        format!(
            "skill {skill}: in the skill table, {learned}; a press now: {}",
            check_note(&self.run_skill_checks(&mut trigger, None))
        )
    }

    fn run_skill_checks(
        &self,
        trigger: &mut Trigger,
        geometry: Option<(&dyn MovementWorld, &dyn PickScene)>,
    ) -> Result<(), CheckResult> {
        self.run_checks(trigger, geometry, false)
    }

    /// SKC-040's checks from `trigger.next_check`; with `before_targeting`, only those `skills.check_order` lists
    /// before `target` (SKC-041), all of them when it lists no `target` (SKC-044, Q-2396).
    fn run_checks(
        &self,
        trigger: &mut Trigger,
        geometry: Option<(&dyn MovementWorld, &dyn PickScene)>,
        before_targeting: bool,
    ) -> Result<(), CheckResult> {
        let Some(skill) = self.skill(trigger.skill) else {
            return Err(SkillString::Unknown.into());
        };
        let Some(ctx) = Context::new(self, skill) else {
            return Err(CheckResult::Refused(Refusal::Silent));
        };
        if skill.name("caster") == Some("familiar") {
            return Err(SkillString::NotAllowed.into());
        }
        let rows = Rows::from_profile(&self.content.profile);
        let resolved = OnceCell::new();
        let selected = trigger.target;
        let target = || *resolved.get_or_init(|| ctx.target(selected));
        for (i, check) in rows.check_order.iter().enumerate().skip(trigger.next_check) {
            if before_targeting && *check == Check::Target {
                return Ok(());
            }
            match check {
                Check::Dead => {
                    if ctx.own.life != Life::Alive
                        && !(skill.flag("usable_dead") && target().is_ok_and(|id| id == Some(ctx.own.id)))
                    {
                        return Err(SkillString::Dead.into());
                    }
                    if ctx.own.state & state_bits::PROTECTED != 0
                        && self.content.profile.bool("skills.cast_while_protected") != Some(true)
                    {
                        return Err(SkillString::NotAllowed.into());
                    }
                }
                Check::Target => {
                    if skill.name("aim") == Some("ground") && trigger.point.is_none() && !trigger.at_player {
                        trigger.next_check = i;
                        return Err(CheckResult::Ground {
                            effect: skill.number("target_effect"),
                            radius: skill.float("aim_radius", 0.0),
                        });
                    }
                    if skill.name("aim") == Some("own_status")
                        && trigger.status.is_none()
                        && !trigger.at_player
                    {
                        trigger.next_check = i;
                        return Err(CheckResult::Status);
                    }
                    if let Some(point) = trigger.point {
                        let Some((world, _)) = geometry else {
                            return Err(CheckResult::Geometry);
                        };
                        if !world.inside(cs_world::movement::xz(point)) {
                            return Err(SkillString::BadTarget.into());
                        }
                    }
                    target()?;
                }
                Check::Range => ctx.range(target().ok().flatten(), selected, trigger.point)?,
                Check::Sight => {
                    let selected = target().ok().flatten();
                    if ctx.checks_sight(&rows, selected, trigger.point) {
                        let Some((world, scene)) = geometry else {
                            return Err(CheckResult::Geometry);
                        };
                        if ctx.sight_blocked(selected, trigger.point, world, scene, Sighted::Pressed) {
                            return Err(SkillString::Sight.into());
                        }
                    }
                }
                Check::Repeat => {
                    // SKC-046: `skills.messages.repeat` prints only when it is defined.
                    if target().is_ok_and(|id| id == Some(ctx.own.id)) && ctx.repeat_refused() {
                        return Err(SkillString::Repeat.into());
                    }
                }
                Check::Rule(stage) => ctx.client_rule(target().ok().flatten(), trigger.point, stage)?,
                Check::Known if trigger.skip_known => {}
                _ => ctx.simple(check, trigger.item.is_some())?,
            }
        }
        if before_targeting {
            return Ok(());
        }
        // The request always needs a resolved aim, even when a profile leaves the target check out.
        if !rows.check_order.contains(&Check::Target) && !trigger.at_player {
            match skill.name("aim") {
                Some("ground") if trigger.point.is_none() => {
                    return Err(CheckResult::Ground {
                        effect: skill.number("target_effect"),
                        radius: skill.float("aim_radius", 0.0),
                    });
                }
                Some("own_status") if trigger.status.is_none() => return Err(CheckResult::Status),
                _ => {}
            }
        }
        trigger.target = match skill.name("aim") {
            Some("self" | "around_self" | "ground" | "own_status") => None,
            _ => target()?,
        };
        Ok(())
    }

    pub(crate) fn cast_familiar_skill(
        &mut self,
        id: u32,
        selected: Option<EntityId>,
        quiet: bool,
        geometry: &impl MovementWorld,
        scene: &impl PickScene,
    ) -> bool {
        let result = (|| {
            let skill = self.skill(id).ok_or(SkillString::Unknown)?;
            let hud = self.hud.as_ref().ok_or(SkillString::NotAllowed)?;
            let model = &hud.items.familiars;
            let pet = model.own().ok_or(SkillString::NotAllowed)?;
            let caster = model.own.ok_or(SkillString::NotAllowed)?;
            let world = self.world_entities.as_ref().ok_or(SkillString::NotAllowed)?;
            let own = world.store.get(caster).ok_or(SkillString::NotAllowed)?;
            let player = world.store.own_entity().ok_or(SkillString::NotAllowed)?;
            let ctx = Context {
                front: self,
                own,
                skill,
                zone: self.world_player().ok_or(SkillString::NotAllowed)?.zone,
                pet: Some(pet),
            };
            if player.life != Life::Alive || own.life != Life::Alive {
                return Err(SkillString::Dead.into());
            }
            if model
                .pending_skill
                .is_some_and(|(_, until)| self.time.now < until)
            {
                return Err(SkillString::Busy.into());
            }
            let point = if skill.name("aim") == Some("ground") {
                let at_target = self
                    .content
                    .profile
                    .list("fam.skills.aim_at_target")
                    .unwrap_or_default()
                    .contains(&i64::from(id).into());
                let position = selected
                    .filter(|_| at_target)
                    .and_then(|id| world.store.get(id))
                    .unwrap_or(own)
                    .motion
                    .displayed
                    .position;
                if !geometry.inside(cs_world::movement::xz(position)) {
                    return Err(SkillString::BadTarget.into());
                }
                let height = geometry.entity_ground(position).ok_or(SkillString::BadTarget)?;
                Some(position.with_y(height))
            } else {
                None
            };
            let target = ctx.target(selected)?;
            let rows = Rows::from_profile(&self.content.profile);
            for check in &rows.check_order {
                match check {
                    Check::Range => ctx.range(target, selected, point)?,
                    Check::Sight
                        if ctx.checks_sight(&rows, target, point)
                            && ctx.sight_blocked(target, point, geometry, scene, Sighted::Familiar) =>
                    {
                        return Err(SkillString::Sight.into());
                    }
                    Check::Rule(stage) => ctx.client_rule(target, point, stage)?,
                    // SKC-046 tests the player's own statuses, so it applies when the familiar aims at the
                    // player, and refuses as the player's cast does.
                    Check::Repeat if target == Some(player.id) && ctx.repeat_refused() => {
                        return Err(SkillString::Repeat.into());
                    }
                    _ => ctx.simple(check, false)?,
                }
            }
            let target = if matches!(skill.name("aim"), Some("self" | "around_self" | "ground")) {
                None
            } else {
                target
            };
            Ok((target, point))
        })();
        let (target, point) = match result {
            Ok(aim) => aim,
            Err(refusal) => {
                if !quiet {
                    self.skill_refusal(id, refusal);
                }
                return false;
            }
        };
        let Some(world) = &mut self.world_entities else {
            return false;
        };
        let seq = world.skills.next_sequence();
        if self
            .send_world(ClientMessage::SkillCast {
                seq,
                skill: id,
                target,
                point: point.map(|point| point.to_array()),
                status: None,
                power: None,
                familiar: Some(true),
            })
            .is_err()
        {
            return false;
        }
        if let Some(hud) = &mut self.hud {
            let timeout = self
                .content
                .profile
                .float("skills.request_timeout")
                .unwrap_or(2.0);
            hud.items.familiars.pending_skill = Some((id, self.time.now + timeout));
        }
        true
    }

    pub(super) fn skill_class(&self) -> u16 {
        self.hud.as_ref().map_or(0, |hud| hud.items.player.class)
    }

    pub(super) fn skill_feedback(&mut self, skill: u32, code: SkillString) {
        self.skill_refusal(skill, Refusal::Code(code));
    }

    pub(super) fn skill_refusal(&mut self, skill: u32, refusal: Refusal) {
        let name = self
            .skill(skill)
            .and_then(|row| row.name("name"))
            .map(|id| self.content.format(&self.options.language, id, &[]))
            .unwrap_or_default();
        match refusal {
            Refusal::Silent => {}
            Refusal::Rule {
                text: Some(text),
                colour,
            } => self.skill_line(&text, &name, colour),
            Refusal::Rule { text: None, .. } => {}
            Refusal::Code(code) => {
                // SKC-040: a client check prints `skills.messages.<check>`, keyed by the check's own name; strings
                // are looked up by that exact key, with no fallback to another (SKC-090, Q-1759). SKC-041 keeps
                // `bad_target` for a target that fails `affects`.
                let code = match code {
                    SkillString::Stunned | SkillString::Silenced => SkillString::State,
                    SkillString::NotKnown => SkillString::Known,
                    SkillString::NoMp => SkillString::Mp,
                    SkillString::NoHp => SkillString::Hp,
                    SkillString::NoItem => SkillString::Item,
                    SkillString::NoTarget => SkillString::Target,
                    SkillString::TooFar => SkillString::Range,
                    _ => code,
                };
                let message = code.message(&self.content.profile);
                if message.as_ref().is_some_and(|msg| msg.silent) {
                    return;
                }
                let class = self.skill_class();
                let id = message
                    .as_ref()
                    .and_then(|msg| {
                        msg.by_class
                            .iter()
                            .find(|row| row.classes.contains(&class))
                            .map(|row| row.string.as_str())
                            .or(msg.string.as_deref())
                    })
                    .unwrap_or(code.id());
                if code == SkillString::Cooldown && message.is_none() && !self.has_skill_line(code.id()) {
                    return;
                }
                let colour = message.as_ref().and_then(|msg| msg.colour).or_else(|| {
                    (code == SkillString::Using)
                        .then(|| Settings::from_profile(&self.content.profile).colour_state)
                });
                self.skill_line(id, &name, colour);
            }
        }
    }

    pub(super) fn skill_line(&mut self, id: &str, name: &str, colour: Option<u32>) {
        if !self.has_skill_line(id) {
            return;
        }
        let text = self
            .content
            .format(&self.options.language, id, &[("name", Text::Text(name))]);
        let colour = colour
            .or_else(|| {
                self.content
                    .profile
                    .int("skills.messages.colour_error")
                    .map(|v| v as u32)
            })
            .unwrap_or(0xffff3b3b);
        self.hud_line(text, colour);
    }

    pub(super) fn has_skill_line(&self, id: &str) -> bool {
        let default = cs_profile::engine::fonts::default_language(&self.content.profile).to_ascii_lowercase();
        let language = self.options.language.to_ascii_lowercase();
        self.content
            .strings
            .get(&language, id)
            .or_else(|| self.content.strings.get(&default, id))
            .is_some()
    }

    /// INP-063, SKC-043, SKS-039 (Q-2441): the sight test of the matching `skills.auto_attack` row's skill at the
    /// selected target, as a pressed skill's is made (SKC-043's `sight_affects`, `sight_ignore_zones` and
    /// `skills.sight_short`), with the row's interval and the last automatic cast's start. `None` when no row
    /// matches.
    pub(crate) fn automatic_sight(
        &self,
        geometry: &impl MovementWorld,
        scene: &impl PickScene,
    ) -> Option<crate::world::pick::AutomaticSight> {
        let world = self.world_entities.as_ref()?;
        let row = self.skill(crate::world::pick::auto_attack_skill(
            &self.content,
            &world.store,
        )?)?;
        let ctx = Context::new(self, row)?;
        let target = match self.world_target() {
            Some(crate::world::pick::Selection::Entity(id)) => Some(id),
            _ => None,
        };
        let rows = Rows::from_profile(&self.content.profile);
        let blocked = target.is_some()
            && ctx.checks_sight(&rows, target, None)
            && ctx.sight_blocked(target, None, geometry, scene, Sighted::Automatic);
        let gap = self
            .content
            .profile
            .float("skills.auto_attack_gap")
            .unwrap_or(0.0)
            .max(0.0);
        let speed = f64::from(ctx.own.attack_rate());
        let speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        Some(crate::world::pick::AutomaticSight {
            target,
            blocked,
            interval: (f64::from(self.cast_timing(row).cast_time) + gap) / speed,
            last_shot: world.skills.automatic_started,
        })
    }

    /// INP-063, SKC-043 (Q-2441): a try of the automatic skill found its way blocked: SKC-043's line, as a pressed
    /// skill's refusal prints it.
    pub(crate) fn automatic_sight_refused(&mut self) {
        let skill = self
            .world_entities()
            .and_then(|store| crate::world::pick::auto_attack_skill(&self.content, store));
        if let Some(skill) = skill {
            self.skill_feedback(skill, SkillString::Sight);
        }
    }

    /// The timing the client predicts an own cast with: the `skill_timing` rule's numbers, else the row's (SKS-034,
    /// SKS-037; SKC-052, SKC-060, Q-2377, Q-2390).
    pub(super) fn cast_timing(&self, skill: Skill<'_>) -> CastTiming {
        let base = skill.float("cast_time", 0.0);
        let cooldown = skill.float("cooldown", 0.0);
        let Some(ctx) = Context::new(self, skill) else {
            return CastTiming {
                cast_time: base,
                fire_at: 1.0,
                fire_delay: 0.0,
                cooldown,
            };
        };
        let speed = ctx.cast_speed();
        let default = if base > 0.0 {
            (base / speed).clamp(0.05, 60.0)
        } else {
            0.0
        };
        let [cast_time, fire_at, fire_delay, rule_cooldown] = ctx.timing();
        let cast_time = cast_time.map_or(default, |time| time as f32);
        CastTiming {
            cast_time,
            fire_at: fire_at.filter(|value| (0.0..=1.0).contains(value)).unwrap_or(1.0),
            fire_delay: fire_delay
                .filter(|value| (0.0..=5.0).contains(value) && cast_time > 0.0)
                .unwrap_or(0.0),
            cooldown: rule_cooldown.map_or(cooldown, |time| time as f32),
        }
    }
}

/// Which cast a sight test is for, for the developer client trace.
#[derive(Clone, Copy)]
enum Sighted {
    /// A pressed skill's checks (SKC-040).
    Pressed,
    /// The own familiar's skill (FAM-052).
    Familiar,
    /// The automatic skill's sight test before the frame's input (INP-063, Q-2441).
    Automatic,
}

impl Sighted {
    fn name(self) -> &'static str {
        match self {
            Self::Pressed => "pressed",
            Self::Familiar => "by the familiar",
            Self::Automatic => "automatic",
        }
    }
}

/// An own cast's predicted timing (SKS-034, SKS-037).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct CastTiming {
    /// The cast time in seconds; 0 for an instant skill.
    pub(super) cast_time: f32,
    /// The fire's share of the cast time, 0 – 1.
    pub(super) fire_at: f64,
    /// SKC-052 (Q-2390): the seconds the fire comes after the cast time's share, while the cast action blends in
    /// (0 – 5 s, 0 when absent or for a cast time of 0).
    pub(super) fire_delay: f64,
    /// The cooldown in seconds (SKC-060, Q-2377).
    pub(super) cooldown: f32,
}

enum CheckResult {
    Refused(Refusal),
    Geometry,
    Ground { effect: Option<u32>, radius: f32 },
    Status,
}

/// TST-050 (dev): the outcome of the client's skill checks in a few words, for a played sequence's notes and the
/// developer client trace.
fn check_note(checked: &Result<(), CheckResult>) -> String {
    match checked {
        Ok(()) => "checks passed".into(),
        Err(CheckResult::Geometry) => "waits for the zone geometry (a sight or point check)".into(),
        Err(CheckResult::Ground { .. }) => "aims at the ground first".into(),
        Err(CheckResult::Status) => "picks an own status first".into(),
        Err(CheckResult::Refused(refusal)) => refusal_note(refusal),
    }
}

/// TST-050 (dev): a refusal in a few words: the check's message key, the rule's text, or a silent refusal.
fn refusal_note(refusal: &Refusal) -> String {
    match refusal {
        Refusal::Code(code) => format!(
            "refused: {}",
            code.id().strip_prefix("skills.messages.").unwrap_or(code.id())
        ),
        Refusal::Rule { text: Some(text), .. } => format!("refused by the skill rule: {text:?}"),
        Refusal::Rule { text: None, .. } => "refused by the skill rule, with no line".into(),
        Refusal::Silent => "refused silently (no own figure or world player)".into(),
    }
}

impl From<Refusal> for CheckResult {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<SkillString> for CheckResult {
    fn from(code: SkillString) -> Self {
        Self::Refused(code.into())
    }
}

struct Context<'a> {
    front: &'a FrontRuntime,
    own: &'a Entity,
    skill: Skill<'a>,
    zone: u16,
    pet: Option<&'a crate::m13::familiars::Companion>,
}

impl<'a> Context<'a> {
    fn new(front: &'a FrontRuntime, skill: Skill<'a>) -> Option<Self> {
        Some(Self {
            front,
            own: front.world_entities()?.own_entity()?,
            skill,
            zone: front.world_player()?.zone,
            pet: None,
        })
    }

    fn simple(&self, check: &Check, item_cast: bool) -> Result<(), Refusal> {
        use SkillString as S;
        let skill = self.skill;
        let profile = &self.front.content.profile;
        let player = self.front.world_player().ok_or(Refusal::Silent)?;
        let form = self.own.outfit.form.unwrap_or_default();
        let needs_weapon = skill.boolean("weapon_any", false) || skill.list("weapon").next().is_some();
        let code = match check {
            Check::Busy
                if self
                    .front
                    .world_entities
                    .as_ref()
                    .is_some_and(|world| world.skills.busy(self.own.id, skill, &world.store, profile)) =>
            {
                S::Busy
            }
            Check::State if self.own.state & state_bits::STUNNED != 0 || self.has_status_flag("stunned") => {
                S::Stunned
            }
            Check::State
                if (self.own.state & state_bits::SILENCED != 0 || self.has_status_flag("silenced"))
                    && !skill.flag("usable_silenced") =>
            {
                S::Silenced
            }
            Check::State if needs_weapon && self.has_status_flag("disarmed") => S::State,
            Check::Cooldown => return self.cooldown().map_or(Ok(()), |code| Err(code.into())),
            Check::Zone
                if skill.list("zones").next().is_some() && !skill.contains("zones", self.zone.into()) =>
            {
                S::Zone
            }
            Check::Form
                if skill.list("forms").next().is_some()
                    && !super::listed_forms_allow(
                        skill.contains("forms", form),
                        form,
                        skill.boolean("no_form", false),
                    ) =>
            {
                S::Form
            }
            Check::Form
                if form != 0
                    && (skill.boolean("no_form", false) && !skill.contains("forms", form)
                        || skill.list("forms").next().is_none()
                            && self.form_row().and_then(|row| row.name("skill_mode")) == Some("listed")) =>
            {
                S::Form
            }
            Check::Known if !item_cast && !self.known() => S::NotKnown,
            Check::Mp
                if f64::from(self.pet.map_or(player.character.mp, |pet| pet.mp[0])) < self.cost("mp") =>
            {
                S::NoMp
            }
            Check::Hp
                if self.cost("hp") > 0.0
                    && f64::from(self.pet.map_or(player.character.hp, |pet| pet.hp[0]))
                        <= self.cost("hp") =>
            {
                S::NoHp
            }
            Check::Weapon if needs_weapon => {
                let [right, left] = hands(self.front, self.own);
                if skill.boolean("weapon_any", false) && right.is_none() && left.is_none() {
                    return Err(if self.has_message(S::NoWeapon) {
                        S::NoWeapon
                    } else {
                        S::Weapon
                    }
                    .into());
                }
                let matching = |item: Option<u32>| {
                    item.and_then(|item| weapon_kind(self.front, item))
                        .is_some_and(|kind| skill.contains("weapon", kind))
                };
                let passes = match skill.name("weapon_hand") {
                    Some("left") => matching(left),
                    Some("right") => matching(right),
                    Some("left_first") => matching(left.or(right)),
                    _ => matching(right) || matching(left),
                };
                if skill.list("weapon").next().is_none() || passes {
                    return Ok(());
                }
                S::Weapon
            }
            Check::Item => {
                let needs_item = if item_cast {
                    false
                } else {
                    let cost = self.skill_cost();
                    let item = cost
                        .as_ref()
                        .map_or_else(|| skill.number("item"), |cost| rules::uint_field(cost, "item"));
                    let count = cost
                        .as_ref()
                        .and_then(|cost| rules::uint_field(cost, "item_count"))
                        .unwrap_or_else(|| skill.number("item_count").unwrap_or(1));
                    item.is_some_and(|id| self.carried(id) < u64::from(count))
                };
                if needs_item
                    || skill
                        .number("require_item")
                        .is_some_and(|id| self.carried(id) == 0)
                {
                    S::NoItem
                } else {
                    return Ok(());
                }
            }
            _ => return Ok(()),
        };
        Err(code.into())
    }

    fn has_message(&self, code: SkillString) -> bool {
        code.message(&self.front.content.profile).is_some()
            || code
                .resolve(
                    &self.front.content.profile,
                    &self.front.content.strings,
                    &self.front.options.language,
                )
                .is_some()
    }

    fn cooldown(&self) -> Option<SkillString> {
        let items = &self.front.hud.as_ref()?.items;
        let cooldowns = if self.pet.is_some() {
            &items.familiars.cooldowns
        } else {
            &items.hotkey.cooldowns
        };
        let (skill, group, global) = cooldowns.active(self.skill.id(), self.skill.0, self.front.time.now);
        if group && self.has_message(SkillString::CooldownGroup) {
            Some(SkillString::CooldownGroup)
        } else if skill || group || global {
            Some(SkillString::Cooldown)
        } else {
            None
        }
    }

    fn form_row(&self) -> Option<Skill<'_>> {
        Some(Skill(
            self.front
                .content
                .tables
                .get("forms")?
                .get(KeyRef::U32(self.own.outfit.form?))?,
        ))
    }

    fn known(&self) -> bool {
        if let Some(pet) = self.pet {
            return self.skill.name("caster") == Some("familiar")
                && u32::from(pet.level) >= self.skill.number("required").unwrap_or_default()
                && (self.skill.list("familiar_kinds").next().is_none()
                    || self.skill.contains("familiar_kinds", u32::from(pet.kind)));
        }
        if let Some(value) = self.front.skill_rule("skill_known", || {
            vec![self.character(self.own), self.rule_skill()]
        }) && let RuleValue::Bool(known) = value
        {
            return known;
        }
        let skill = self.skill;
        let class = u32::from(self.front.skill_class());
        let page = skill.number("page").unwrap_or_default();
        let points = if page == 0 {
            u32::from(self.own.level)
        } else {
            self.front
                .world_entities
                .as_ref()
                .and_then(|world| world.skills.pages.get(&(page as u8)))
                .copied()
                .map(u32::from)
                .unwrap_or_default()
        };
        (skill.list("classes").next().is_none() || skill.contains("classes", class))
            && points >= skill.number("required").unwrap_or_default()
            && skill.number("quest").is_none_or(|quest| {
                self.front
                    .skill_rule("quest_done", || {
                        vec![self.character(self.own), RuleValue::Int(quest.into())]
                    })
                    .and_then(|result| result.as_bool())
                    .unwrap_or_else(|| {
                        self.front
                            .hud
                            .as_ref()
                            .is_some_and(|hud| hud.skill_window.quests.contains(&quest))
                    })
            })
    }

    fn cost(&self, stat: &str) -> f64 {
        let column = if stat == "hp" { "hp_cost" } else { "mp_cost" };
        self.rule_number("skill_cost", stat)
            .unwrap_or_else(|| f64::from(self.skill.number(column).unwrap_or_default()))
    }

    fn carried(&self, id: u32) -> u64 {
        let Some(hud) = &self.front.hud else { return 0 };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.front.content.profile);
        let data = item_runtime::data(
            &self.front.content,
            &self.front.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        if self.pet.is_some() {
            crate::m13::familiars::skill_count(&hud.items.core, &data, id)
        } else {
            super::hotbar::carried_count(&hud.items.core.copy, &data, id)
        }
    }

    fn target(&self, selected: Option<EntityId>) -> Result<Option<EntityId>, SkillString> {
        let world = self.front.world_entities.as_ref().ok_or(SkillString::NoTarget)?;
        let aim = self.skill.name("aim").unwrap_or("target");
        let candidate = selected
            .and_then(|id| world.store.get(id))
            .filter(|t| t.kind.is_character());
        let alive = |entity: &Entity| {
            entity.life == Life::Alive
                || entity.id == self.own.id && self.skill.flag("usable_dead")
                || self.skill.name("affects") == Some("dead_friends") && entity.kind == Kind::Player
        };
        match aim {
            "self" | "own_status" => Ok(Some(self.own.id)),
            "around_self" | "ground" => Ok(None),
            "party_pick" => {
                let row = world
                    .skills
                    .party_target
                    .map(Some)
                    .or_else(|| self.front.selected_party_member());
                if row.is_none() && selected.is_none() {
                    return Ok(Some(self.own.id));
                }
                candidate
                    .filter(|entity| entity.id == self.own.id || world.targeting.party.contains(&entity.id))
                    .map(|entity| entity.id)
                    .or(row.flatten())
                    .map(Some)
                    .ok_or(SkillString::NoTarget)
            }
            // SKS-032 (Q-2162): a named target that is gone or outside the interest area is `no_target`, not
            // the player. The interest area as the client knows it is the store: an entity the server despawned
            // (fading out, or a removed corpse) or a hidden enemy the player does not see has left it.
            "target_or_self" | "friend_or_self"
                if selected.is_some_and(|id| id != self.own.id)
                    && candidate.is_none_or(|entity| entity.despawned() || entity.unseen_enemy()) =>
            {
                Err(SkillString::NoTarget)
            }
            "target_or_self" | "friend_or_self" => Ok(Some(
                candidate
                    .filter(|entity| alive(entity))
                    .filter(|entity| {
                        if aim == "friend_or_self" {
                            self.relation(entity) == "friend"
                        } else {
                            self.affects(entity)
                        }
                    })
                    .map_or(self.own.id, |entity| entity.id),
            )),
            _ => {
                let target = candidate
                    .filter(|entity| alive(entity))
                    .ok_or(SkillString::NoTarget)?;
                self.affects(target)
                    .then_some(Some(target.id))
                    .ok_or(SkillString::BadTarget)
            }
        }
    }

    fn relation(&self, target: &Entity) -> &'static str {
        if let Some(RuleValue::Str(relation) | RuleValue::Enum(relation)) =
            self.front.skill_rule("relation", || {
                vec![self.character(self.own), self.character(target)]
            })
        {
            match relation.as_str() {
                "self" => return "self",
                "friend" => return "friend",
                "enemy" => return "enemy",
                _ => {}
            }
        }
        if target.id == self.own.id {
            "self"
        } else if target.kind == Kind::Player && target.nation != self.own.nation
            || target.kind != Kind::Player && self.hostile(target)
        {
            "enemy"
        } else {
            "friend"
        }
    }

    fn hostile(&self, target: &Entity) -> bool {
        let Some(world) = &self.front.world_entities else {
            return false;
        };
        world
            .hostility(&self.front.content)
            .hostile(&world.store, target, &world.targeting.party)
    }

    fn affects(&self, target: &Entity) -> bool {
        let relation = self.relation(target);
        let world = self.front.world_entities.as_ref();
        match self.skill.name("affects").unwrap_or("enemies") {
            "self" => target.id == self.own.id,
            "friends" => matches!(relation, "friend" | "self"),
            "friends_other" => relation == "friend",
            "party" => {
                target.id == self.own.id
                    || world.is_some_and(|world| world.targeting.party.contains(&target.id))
            }
            "clan" => {
                target.id == self.own.id
                    || self
                        .own
                        .social
                        .as_ref()
                        .zip(target.social.as_ref())
                        .is_some_and(|(a, b)| {
                            a.clan
                                .as_ref()
                                .zip(b.clan.as_ref())
                                .is_some_and(|(a, b)| a.id == b.id)
                        })
            }
            "npcs" => matches!(target.kind, Kind::Npc | Kind::Monster),
            "everyone" => true,
            "dead_friends" => {
                relation == "friend" && target.kind == Kind::Player && target.life != Life::Alive
            }
            "owner" => self
                .own
                .companion
                .is_some_and(|companion| companion.owner == target.id),
            _ => relation == "enemy" && self.hostile(target),
        }
    }

    fn range(
        &self,
        target: Option<EntityId>,
        selected: Option<EntityId>,
        point: Option<Vec3>,
    ) -> Result<(), SkillString> {
        if matches!(
            self.skill.name("aim"),
            Some("self" | "around_self" | "own_status")
        ) || self.skill.name("aim") == Some("party_pick") && target != selected
        {
            return Ok(());
        }
        let profile = &self.front.content.profile;
        let mut range = match self.skill.name("range_mode") {
            Some("unlimited") => return Ok(()),
            Some("reach") => {
                let reach = hands(self.front, self.own)
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item_row(self.front, item))
                    .find_map(|row| match row.get("reach") {
                        Some(cs_world::items::ItemValue::F32(value)) if value > 0.0 => Some(value),
                        _ => None,
                    })
                    .unwrap_or(2.0);
                reach * self.skill.float("range_scale", 1.0)
            }
            _ => self.skill.float("range", 0.0),
        };
        let margin = profile.float("skills.range_margin").unwrap_or_default();
        let position = if let Some(point) = point {
            range += profile.float("skills.range_margin_ground").unwrap_or(margin) as f32;
            point
        } else {
            let Some(target) =
                target.and_then(|id| self.front.world_entities().and_then(|store| store.get(id)))
            else {
                return Ok(());
            };
            range += margin as f32;
            if profile.bool("skills.range_target_radius").unwrap_or(true) {
                range += target.traits.radius;
            }
            if profile.bool("skills.range_caster_radius").unwrap_or(false) {
                range += self.own.traits.radius;
            }
            target.motion.displayed.position
        };
        use cs_world::movement::xz;
        (xz(self.own.motion.displayed.position).distance(xz(position)) <= range)
            .then_some(())
            .ok_or(SkillString::TooFar)
    }

    /// SKC-043: whether this cast is tested for its sight. A ground cast is, from mid-height to the aim point, only
    /// while `skills.sight_ground` holds; without it only its range is tested (Q-2563). A zone in
    /// `skills.sight_ignore_zones` still tests it, without the objects ([`Self::sight_objects`], Q-2646).
    fn checks_sight(&self, rows: &Rows, target: Option<EntityId>, point: Option<Vec3>) -> bool {
        let profile = &self.front.content.profile;
        let ground = point.is_some();
        if ground && !profile.bool("skills.sight_ground").unwrap_or(true) {
            return false;
        }
        (ground || target.is_some_and(|id| id != self.own.id))
            && rows
                .sight_affects
                .iter()
                .any(|affects| Some(affects.name()) == self.skill.name("affects"))
    }

    /// SKC-043, ZON-049 (Q-2646): whether the sight test tests the placed objects' part collision: not in a zone of
    /// `skills.sight_ignore_zones`, where only the zone's collision faces block.
    fn sight_objects(&self) -> bool {
        !Options::from_profile(&self.front.content.profile)
            .sight_ignore_zones
            .contains(&self.zone)
    }

    /// SKC-043: whether the line of sight from the caster's mid-height to the target's mid-height (or the aim
    /// point), `skills.sight_short` short of it, is blocked by collision (ZON-049, [`super::sight::test_sight`];
    /// Q-2646: never by a drawn object, never by the camera). `scene` only names what blocked it: the developer
    /// client trace logs each blocked test of a pressed or familiar skill in full, and the automatic skill's when its
    /// answer changes.
    fn sight_blocked(
        &self,
        target: Option<EntityId>,
        point: Option<Vec3>,
        geometry: &dyn MovementWorld,
        scene: &dyn PickScene,
        sighted: Sighted,
    ) -> bool {
        let middle =
            |entity: &Entity| entity.motion.displayed.position + Vec3::Y * (entity.traits.height * 0.5);
        let Some(destination) = point.or_else(|| {
            target
                .and_then(|id| self.front.world_entities()?.get(id))
                .map(middle)
        }) else {
            return false;
        };
        let origin = middle(self.own);
        let short = self
            .front
            .content
            .profile
            .float("skills.sight_short")
            .unwrap_or(0.2) as f32;
        let Some(test) = super::sight::test_sight(origin, destination, short, self.sight_objects(), geometry)
        else {
            return false;
        };
        if crate::world::client_trace::on() {
            let heights = format!(
                "skill {} {} on {target:?}{}: caster {} height {:.2}, target height {:?}",
                self.skill.id(),
                sighted.name(),
                point.map_or_else(String::new, |point| format!(" point {:.2?}", point.to_array())),
                self.own.id,
                self.own.traits.height,
                target
                    .and_then(|id| self.front.world_entities()?.get(id))
                    .map(|entity| entity.traits.height),
            );
            let line = format!("{heights}: {}", test.describe(scene));
            match sighted {
                Sighted::Automatic => crate::world::client_trace::changed("sight_test", line),
                _ if test.blocked() => crate::world::client_trace::line("sight_test", format_args!("{line}")),
                _ => {}
            }
        }
        test.blocked()
    }

    fn effects(&self, skill: u32) -> impl Iterator<Item = Skill<'_>> {
        let table = self.front.content.tables.get("skill_effects");
        (0..4).filter_map(move |order| {
            let key = KeyTuple::new(&[KeyPart::U32(skill), KeyPart::U32(order)])?;
            table?.get(key).map(Skill)
        })
    }

    fn mods(&self, skill: u32, status: u16) -> impl Iterator<Item = Value<'_>> {
        self.effects(skill)
            .filter(move |row| row.number("status") == Some(u32::from(status)))
            .flat_map(|row| row.list("mods"))
    }

    fn status(&self, id: u16) -> Option<Skill<'_>> {
        self.front
            .content
            .tables
            .get("statuses")?
            .get(KeyRef::U32(id.into()))
            .map(Skill)
    }

    fn has_status_flag(&self, name: &str) -> bool {
        if let Some(pet) = self.pet {
            return pet.statuses.iter().any(|entry| {
                self.status(entry.status).is_some_and(
                    |row| matches!(row.0.get("states"), Some(Value::Flags(flags)) if flags.contains(name)),
                )
            });
        }
        self.front.world_entities.as_ref().is_some_and(|world| {
            world.skills.statuses.values().any(|entry| {
                self.status(entry.status).is_some_and(|row| {
                    matches!(row.0.get("states"), Some(Value::Flags(flags))
                if flags.contains(name))
                })
            })
        })
    }

    fn cast_speed(&self) -> f32 {
        let Some(world) = &self.front.world_entities else {
            return 1.0;
        };
        world
            .skills
            .statuses
            .values()
            .filter_map(|entry| Some((entry.skill?, entry.status)))
            .flat_map(|(skill, status)| self.mods(skill, status))
            .filter_map(|value| {
                let mut fields = value.record_fields()?;
                let key = fields.find(|(name, _)| *name == "value")?.1.clone();
                (crate::items::hotkey::column_name(Some(key)) == Some("cast_speed")).then(|| {
                    let percent = fields
                        .find(|(name, _)| *name == "percent")
                        .map(|(_, value)| value.clone());
                    number(percent).unwrap_or(100) as f32 / 100.0
                })
            })
            .product()
    }

    fn repeat_refused(&self) -> bool {
        let Some(world) = &self.front.world_entities else {
            return false;
        };
        let configured = self
            .front
            .content
            .profile
            .list("skills.repeat_statuses")
            .unwrap_or_default();
        self.effects(self.skill.id())
            .filter(|effect| effect.name("kind") == Some("status"))
            .any(|effect| {
                let Some(id) = effect.number("status").and_then(|id| u16::try_from(id).ok()) else {
                    return false;
                };
                let Some(incoming) = self.status(id) else {
                    return false;
                };
                if matches!(incoming.0.get("states"), Some(Value::Flags(flags)) if flags.contains("stealth"))
                    && self.has_status_flag("blocks_stealth")
                {
                    return true;
                }
                if !configured.is_empty() && !configured.iter().any(|key| {
                    matches!(key, cs_profile::ProfileValue::Str(key) if incoming.name("key") == Some(key))
                }) {
                    return false;
                }
                let slot = incoming.number("slot").unwrap_or(u32::from(id));
                let policy = incoming
                    .name("repeat_friendly")
                    .or_else(|| incoming.name("repeat"));
                world.skills.statuses.values().any(|held| {
                    let Some(status) = self.status(held.status) else {
                        return false;
                    };
                    status.number("slot").unwrap_or(u32::from(held.status)) == slot
                        && match policy {
                            Some("refuse") => true,
                            Some("refuse_same_kind") => effect.boolean("beneficial", true) == held.beneficial,
                            Some("keep_stronger") => held.skill.is_some_and(|skill| {
                                let held_mods = self.mods(skill, held.status);
                                strength(effect.list("mods")) <= strength(held_mods)
                            }),
                            _ => false,
                        }
                })
            })
    }
}

pub(super) fn hands(front: &FrontRuntime, entity: &Entity) -> [Option<u32>; 2] {
    if let Some(form) = entity
        .outfit
        .form
        .and_then(|id| front.content.tables.get("forms")?.get(KeyRef::U32(id)))
        .map(Skill)
        && !form.boolean("keep_animations", false)
        && (form.number("right_hand").is_some() || form.number("left_hand").is_some())
    {
        return [form.number("right_hand"), form.number("left_hand")];
    }
    hand_slots(front).map(|slot| {
        entity
            .outfit
            .equipment
            .iter()
            .find_map(|&(id, item)| (Some(id) == slot && item != 0).then_some(item))
    })
}

impl FrontRuntime {
    /// The equipment slots of the right and left hands: the `equipment_slots` rows with those roles, else ITM-102's
    /// slots 0 and 1.
    #[doc(hidden)]
    pub fn hand_slots(&self) -> [Option<u8>; 2] {
        hand_slots(self)
    }
}

fn hand_slots(front: &FrontRuntime) -> [Option<u8>; 2] {
    let slots = front.content.tables.get(items::EQUIPMENT_SLOTS);
    [
        ("right_hand", items::DEFAULT_RIGHT_HAND),
        ("left_hand", items::DEFAULT_LEFT_HAND),
    ]
    .map(|(role, default)| match slots {
        Some(slots) => slots
            .rows()
            .map(Skill)
            .find(|row| row.name("role") == Some(role))
            .and_then(|row| u8::try_from(row.id()).ok()),
        None => Some(default),
    })
}

fn item_row(front: &FrontRuntime, item: u32) -> Option<cs_world::items::ItemView<'_>> {
    let profile = front.content.item_profile.as_ref()?;
    let rows = cs_world::items::resolve_rows(
        front.content.tables.get(items::ITEMS)?,
        front.content.tables.get(items::ITEM_VARIANTS),
        profile.variant_divisor(),
        profile.missing_variant_uses_base(),
        item,
    )?;
    Some(rows.view(profile, item))
}

pub(super) fn weapon_kind(front: &FrontRuntime, item: u32) -> Option<u32> {
    item_row(front, item)?.get("kind")?.as_u32()
}

pub(super) fn item_request(
    trigger: &mut Trigger,
    new_seq: Option<u16>,
) -> Option<crate::items::inventory::Effect> {
    use crate::items::inventory::Effect;
    let mut effect = trigger.item.take()?;
    if let Effect::Request { message, seq, .. } | Effect::WindowRequest { message, seq, .. } = &mut effect
        && let ClientMessage::ItemUse {
            seq: wire_seq,
            target,
            point,
            status,
            ..
        } = message
    {
        if let Some(new_seq) = new_seq {
            *seq = new_seq;
            *wire_seq = new_seq;
        }
        *target = trigger.target;
        *point = trigger.point.map(|point| point.to_array());
        *status = trigger.status;
    }
    Some(effect)
}

fn strength<'a>(mods: impl Iterator<Item = Value<'a>>) -> u64 {
    mods.filter_map(|value| {
        let fields = value.record_fields()?;
        Some(
            fields
                .filter_map(|(name, value)| match (name, value) {
                    ("add", Value::Int(value)) => Some(value.unsigned_abs()),
                    ("percent", Value::UInt(value)) => Some(value.abs_diff(100)),
                    _ => None,
                })
                .sum::<u64>(),
        )
    })
    .sum()
}
