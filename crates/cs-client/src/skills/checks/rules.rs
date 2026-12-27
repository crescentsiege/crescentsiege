//! WLD-110 views for the shared skill rules and client-side check.

use cs_engine::{RuleValue, RuleView};
use cs_profile::engine::items_ui::{Options, Rows};
use cs_world::movement::Vec3;

use super::{Context, Entity, EntityId, FrontRuntime, Kind, Refusal, item_runtime, state_bits};
use crate::{
    items::core::{Copy, Player},
    skills::window::{rules as views, stat_values},
};

impl FrontRuntime {
    pub(super) fn skill_rule(&self, name: &str, args: impl FnOnce() -> Vec<RuleValue>) -> Option<RuleValue> {
        let mut host = self.content.rules.as_ref()?.lock().ok()?;
        if !host.is_scripted(name) || host.is_disabled(name) {
            return None;
        }
        let result = host
            .call(name, &args())
            .map_err(|error| tracing::warn!(rule = name, %error, "client skill rule failed"))
            .ok()?;
        (host.consecutive_failures(name) == 0).then_some(result)
    }
}

impl Context<'_> {
    pub(super) fn rule_number(&self, name: &str, field: &str) -> Option<f64> {
        Self::number_field(&self.caster_rule(name)?, field)
    }

    /// `skill_timing`'s `cast_time`, `fire_at` and `cooldown` (SKS-034, SKS-037).
    pub(super) fn timing(&self) -> (Option<f64>, Option<f64>, Option<f64>) {
        let Some(result) = self.caster_rule("skill_timing") else {
            return (None, None, None);
        };
        (
            Self::number_field(&result, "cast_time"),
            Self::number_field(&result, "fire_at"),
            Self::number_field(&result, "cooldown"),
        )
    }

    fn caster_rule(&self, name: &str) -> Option<RuleValue> {
        self.front
            .skill_rule(name, || vec![self.character(self.own), self.rule_skill()])
    }

    fn number_field(result: &RuleValue, field: &str) -> Option<f64> {
        match field_value(result, field)? {
            RuleValue::Real(number) => Some(*number),
            RuleValue::Int(number) => Some(*number as f64),
            _ => None,
        }
    }

    pub(super) fn client_rule(
        &self,
        target: Option<EntityId>,
        point: Option<Vec3>,
        stage: &str,
    ) -> Result<(), Refusal> {
        let value = self.front.skill_rule("skill_client_check", || {
            let character = self.character(self.own);
            let target = target
                .and_then(|id| self.front.world_entities()?.get(id))
                .map_or(RuleValue::Nil, |entity| self.character(entity));
            let point = point.map_or(RuleValue::Nil, |point| {
                RuleValue::record([
                    ("x", RuleValue::Real(point.x.into())),
                    ("y", RuleValue::Real(point.y.into())),
                    ("z", RuleValue::Real(point.z.into())),
                ])
            });
            vec![
                character,
                self.rule_skill(),
                target,
                point,
                RuleValue::Str(stage.into()),
            ]
        });
        let Some(value) = value else { return Ok(()) };
        if matches!(field_value(&value, "kind"), Some(RuleValue::Str(kind) | RuleValue::Enum(kind)) if kind == "ok")
        {
            return Ok(());
        }
        let text = match field_value(&value, "text") {
            Some(RuleValue::Str(text)) => Some(text.clone()),
            _ => None,
        };
        let colour = match field_value(&value, "colour") {
            Some(RuleValue::Int(colour)) => u32::try_from(*colour).ok(),
            _ => None,
        };
        Err(Refusal::Rule { text, colour })
    }

    /// WLD-110's view of `entity` through the shared builders the skill window and the hotbar use (SKS-110). The
    /// local player's view adds the local inventory, skill state and journal; another entity's has its looks only.
    pub(super) fn character(&self, entity: &Entity) -> RuleValue {
        let front = self.front;
        let world = front.world_entities.as_ref();
        let own = entity.id == self.own.id;
        let local = world.filter(|_| own);
        let player = front
            .world_player()
            .filter(|_| own)
            .map(|player| &player.character);
        let hud = front.hud.as_deref();
        let profile = &front.content.profile;
        let options = Options::from_profile(profile);
        let (fallback_player, fallback_rows);
        let (items, rows) = match hud {
            Some(hud) => (&hud.items.player, &hud.items.rows),
            None => {
                fallback_player = Player::default();
                fallback_rows = Rows::from_profile(profile);
                (&fallback_player, &fallback_rows)
            }
        };
        let data = item_runtime::data(&front.content, &front.options.language, items, rows, &options);
        let empty = Copy::default();
        let copy = hud.filter(|_| own).map_or(&empty, |hud| &hud.items.core.copy);
        // Before the first inventory snapshot, and for every other entity, the worn items are its looks.
        let worn = views::worn(&data, copy, |slot| {
            copy.areas
                .is_empty()
                .then(|| views::outfit_item(entity, slot))
                .flatten()
        });
        let statuses = local.into_iter().flat_map(|world| world.skills.statuses.values());
        let window = hud.filter(|_| own).map(|hud| &hud.skill_window);
        let hp = player.map_or(u32::from(entity.hp_pct), |player| player.hp);
        let hp_max = player.map_or(100, |player| player.hp_max).max(1);
        RuleValue::View(RuleView::new([
            ("id", RuleValue::Int(entity.id.into())),
            (
                "kind",
                RuleValue::Enum(
                    match entity.kind {
                        Kind::Player => "player",
                        Kind::Npc => "npc",
                        _ => "monster",
                    }
                    .into(),
                ),
            ),
            ("name", RuleValue::Str(entity.name.clone())),
            (
                "class",
                views::optional(entity.player.map(|player| u32::from(player.class))),
            ),
            (
                "race",
                views::optional(entity.player.map(|player| u32::from(player.race))),
            ),
            ("level", RuleValue::Int(entity.level.into())),
            ("nation", RuleValue::Int(entity.nation.into())),
            ("zone", RuleValue::Int(self.zone.into())),
            (
                "gm",
                RuleValue::Int(if own {
                    front.input.world.gm_level.into()
                } else {
                    i64::from(entity.state & state_bits::GM != 0)
                }),
            ),
            (
                "protected",
                RuleValue::Bool(entity.state & state_bits::PROTECTED != 0),
            ),
            ("posture", views::posture(entity.state, views::moving(entity))),
            (
                "position",
                views::position(entity.motion.displayed.position.to_array()),
            ),
            ("form", views::optional(entity.outfit.form.filter(|&id| id != 0))),
            ("hp", RuleValue::Int(hp.into())),
            ("hp_max", RuleValue::Int(hp_max.into())),
            ("mp", RuleValue::Int(player.map_or(0, |player| player.mp).into())),
            (
                "mp_max",
                RuleValue::Int(player.map_or(0, |player| player.mp_max).into()),
            ),
            (
                "stats",
                RuleValue::map(stat_values(&data).filter(|_| player.is_some())),
            ),
            (
                "base_stats",
                window.map_or(RuleValue::Nil, |window| views::base_stats(window.free_points())),
            ),
            ("base_values", RuleValue::map::<&str>([])),
            ("equipment", views::equipment(&data, worn)),
            ("statuses", views::statuses(&data, statuses.clone())),
            ("states", views::states(&data, statuses, entity.state)),
            (
                "skill_pages",
                views::skill_pages(
                    local
                        .into_iter()
                        .flat_map(|world| world.skills.pages.iter().map(|(&page, &points)| (page, points))),
                ),
            ),
            (
                "quest_events",
                window.map_or(RuleValue::Nil, |window| views::quest_events(&window.quests)),
            ),
            ("clan", views::clan(views::entity_clan(entity))),
            (
                "in_party",
                RuleValue::Bool(entity.state & state_bits::IN_PARTY != 0),
            ),
            (
                "party_leader",
                RuleValue::Bool(entity.state & state_bits::PARTY_LEADER != 0),
            ),
            (
                "carried_counts",
                if own {
                    views::counts_value(&views::carried_counts(&data, copy))
                } else {
                    RuleValue::Nil
                },
            ),
            (
                "selected_buddy",
                views::optional(local.and_then(|world| world.skills.selected_buddy)),
            ),
        ]))
    }

    pub(super) fn skill_cost(&self) -> Option<RuleValue> {
        self.front
            .skill_rule("skill_cost", || vec![self.character(self.own), self.rule_skill()])
    }

    pub(super) fn rule_skill(&self) -> RuleValue {
        views::skill_view(self.skill.0)
    }
}

fn field_value<'a>(value: &'a RuleValue, key: &str) -> Option<&'a RuleValue> {
    match value {
        RuleValue::Record(fields) => fields.get(key),
        _ => None,
    }
}

pub(super) fn uint_field(value: &RuleValue, key: &str) -> Option<u32> {
    match field_value(value, key)? {
        RuleValue::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}
