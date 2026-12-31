use cs_formats::strings::format::Value;
use cs_profile::{
    ProfileValue,
    engine::{front::MessageStyle, items_ui::Options},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
};
use cs_world::{entities::Life, movement::MovementWorld};

use crate::{
    front::{FrontRuntime, Screen, item_runtime::data, pick::PickScene},
    items::{
        core::{self, Core, Data, Gesture, Notice, Place, Source, pos},
        inventory::Effect,
        moves::{self, AreaKind},
    },
    session::{
        m13::{ClientMessage as Request, CompanionCode, CompanionCommand, Stance},
        messages::{ClientMessage, CompanionRole, EntityId, ItemCode, ServerMessage},
    },
    world::pick::Selection,
};

use super::{
    super::{field, string},
    model::{Change, Page, STANCES, code_name, gone_reason, parse_stance, stance_name},
    views::{self, BAR, COMMANDS, FRAME, ITEMS, SKILLS, VITALS, View},
};

const FEED_CONTROLS: [&str; 4] = [
    "group_feed_confirm",
    "group_feed_confirm/text_msg",
    "group_feed_confirm/btn_ok",
    "group_feed_confirm/btn_cancel",
];
const REFUSAL: &str = "fam.command_refusal";
const RED: u32 = 0xffff0000;
const WINDOW_STATE: &str = "state.windows";

fn notice(
    core: &mut Core,
    data: &Data<'_>,
    key: &str,
    value: Option<&ProfileValue>,
    args: &[(&str, Value<'_>)],
    colour: u32,
) {
    if let Some(text) = views::localize(data, text_id(key, value), args) {
        let colour = match value.and_then(|value| field(value, "colour")) {
            Some(ProfileValue::Int(value)) => u32::try_from(*value).unwrap_or(colour),
            _ => colour,
        };
        core.notices.push(Notice { text, colour });
    }
}

fn text_id<'a>(key: &'a str, value: Option<&'a ProfileValue>) -> &'a str {
    value
        .and_then(|value| string(value).or_else(|| field(value, "text").and_then(string)))
        .unwrap_or(key)
}

fn line(core: &mut Core, data: &Data<'_>, name: &str, args: &[(&str, Value<'_>)], colour: u32) {
    let key = format!("fam.lines.{name}");
    let value = data.profile.get(&key);
    if !matches!(
        value.and_then(|value| field(value, "enabled")),
        Some(ProfileValue::Bool(false))
    ) {
        notice(core, data, &key, value, args, colour);
    }
}

fn key_pressed(event: &KeyboardEvent, key: NamedKey) -> bool {
    matches!(event, KeyboardEvent::Key(event) if event.state == ButtonState::Pressed && event.logical == LogicalKey::Named(key))
}

impl FrontRuntime {
    pub(crate) fn familiar_key(
        hud: &mut crate::hud::Hud,
        ui: &mut cs_ui::windows::WindowManager,
        key: &KeyboardEvent,
    ) -> bool {
        let Some(focused) = ui.focused_target() else {
            return false;
        };
        if !key_pressed(key, NamedKey::Escape) {
            return false;
        }
        let mut view = View {
            ui,
            bindings: &hud.windows.m13,
        };
        let model = &mut hud.items.familiars;
        if view.id(COMMANDS) == Some(focused) {
            view.hide(COMMANDS);
            model.commands = None;
            return true;
        }
        if ![FRAME, Page::State.window(), ITEMS, SKILLS]
            .into_iter()
            .any(|name| view.id(name) == Some(focused))
        {
            return false;
        }
        if model.feed.take().is_none() {
            view.close_frame();
            hud.items.core.track_visibility(view.ui);
        }
        true
    }

    pub(crate) fn observe_familiars(&mut self, message: &ServerMessage) {
        self.observe_familiar_speech(message);
        if !matches!(
            message,
            ServerMessage::CompanionInfo { .. }
                | ServerMessage::CompanionGone { .. }
                | ServerMessage::CompanionVitals { .. }
                | ServerMessage::CompanionStanceChanged { .. }
                | ServerMessage::CompanionCommandResult { .. }
                | ServerMessage::CompanionTarget { .. }
                | ServerMessage::FamiliarFeedResult { .. }
                | ServerMessage::FamiliarProgress { .. }
                | ServerMessage::ZoneChange { .. }
                | ServerMessage::AttackResult { .. }
                | ServerMessage::SkillEffect { .. }
                | ServerMessage::SkillFire { .. }
                | ServerMessage::SkillFailed { .. }
                | ServerMessage::Cooldowns { .. }
                | ServerMessage::EntityStatuses { .. }
                | ServerMessage::EntityMove { .. }
        ) {
            return;
        }
        let saved_slots = matches!(
            message,
            ServerMessage::CompanionInfo {
                role: CompanionRole::Familiar,
                ..
            }
        )
        .then(|| {
            self.current_setting("state.familiar_bar")
                .and_then(toml::Value::as_array)
                .cloned()
        })
        .flatten();
        let tick_rate = self.world_player().map_or(20, |player| player.tick_rate);
        let Some(hud) = &mut self.hud else { return };
        let profile = &self.content.profile;
        let options = Options::from_profile(profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let model = &mut hud.items.familiars;
        let mut event = None;
        let mut boxed = None;
        let core = &mut hud.items.core;
        let ordinary = data.integer("fam.lines.colour", 0xffffff00);
        let quiet: Vec<_> = views::list(profile, "fam.quiet_reasons").collect();
        let commands_before = model.commands;
        let progress = |model: &super::model::Familiars| {
            model
                .own()
                .map(|pet| (model.own, pet.serial, pet.kind, pet.level, pet.progress))
        };
        let before = progress(model);
        match model.observe(message, data.integer("fam.hp_low", 30), &quiet) {
            Change::Summoned(replaced) => {
                let focus = view.ui.focused();
                for name in [BAR, VITALS] {
                    if let Some(id) = view.id(name)
                        && !view.visible(name)
                    {
                        view.ui.show(id, true);
                    }
                }
                if let Some(focus) = focus {
                    view.ui.focus(focus);
                }
                view.anchor_vitals(profile);
                if let Some(pet) = model.own() {
                    view.bars(VITALS, &data, pet, None);
                }
                model.last_bars = [None; 4];
                model.skill_hover = None;
                model.drag_skill = None;
                model.automatic.clear();
                model.cast_requests.clear();
                model.pending_skill = None;
                model.cooldowns = Default::default();
                if let Some(rows) = saved_slots {
                    model.slots = [None; 16];
                    for row in rows {
                        if let Some(slot) = row
                            .get("slot")
                            .and_then(toml::Value::as_integer)
                            .and_then(|value| usize::try_from(value).ok())
                            .and_then(|index| model.slots.get_mut(index))
                        {
                            *slot = row
                                .get("skill")
                                .and_then(toml::Value::as_integer)
                                .and_then(|value| u32::try_from(value).ok());
                        }
                    }
                }
                model.idle_since = Some(self.time.now);
                event = Some(if replaced {
                    "familiar_replaced"
                } else {
                    "familiar_summoned"
                });
            }
            Change::Gone(reason) => {
                model.automatic.clear();
                model.cast_requests.clear();
                model.drag_skill = None;
                model.pending_skill = None;
                model.cooldowns = Default::default();
                view.close_frame();
                view.hide(VITALS);
                view.hide(BAR);
                if let Some(id) = profile
                    .get("fam.gone_lines")
                    .and_then(|values| field(values, gone_reason(reason)))
                    .and_then(string)
                {
                    core.line(&data, id, ordinary);
                }
            }
            Change::Vitals { hp, mp, low } => {
                for (change, lost, gained) in [(hp, "hp_lost", "hp_gained"), (mp, "mp_spent", "mp_gained")] {
                    if change != 0 {
                        let colour = if change > 0 {
                            data.integer("fam.lines.gained_colour", 0xff6565ff)
                        } else {
                            data.integer("fam.lines.lost_colour", 0xffff3b3b)
                        };
                        line(
                            core,
                            &data,
                            if change < 0 { lost } else { gained },
                            &[("value", Value::UInt(change.unsigned_abs()))],
                            colour,
                        );
                    }
                }
                if low {
                    event = Some("familiar_hp_low");
                }
            }
            Change::Stance(stance) => {
                let name = stance_name(stance);
                let value = profile
                    .get("fam.stance_lines")
                    .and_then(|values| field(values, name));
                notice(
                    core,
                    &data,
                    &format!("fam.stance_lines.{name}"),
                    value,
                    &[],
                    data.integer("fam.stance_colour", 0xffff00ff),
                );
            }
            Change::None => {}
        }
        if commands_before.is_some() && model.commands.is_none() {
            view.hide(COMMANDS);
        }
        if model.own.is_some() {
            model.cooldowns.observe(
                message,
                model.own,
                |id| crate::skills::cooldown::group(data.tables.get("skills")?.get(id)?),
                profile,
                tick_rate,
                self.time.now,
            );
            if matches!(message,
                ServerMessage::SkillFire { caster, skill, .. }
                | ServerMessage::SkillFailed { caster: Some(caster), skill, .. }
                if model.own == Some(*caster) && model.pending_skill.is_some_and(|(pending, _)| pending == *skill)
            ) {
                model.pending_skill = None;
            }
        }
        let mut level_effect = None;
        let target_name = |id| {
            self.world_entities
                .as_ref()
                .and_then(|world| world.store.get(id))
                .map(|entity| self.content.entity_name(&self.options.language, entity))
                .unwrap_or_default()
        };
        match message {
            ServerMessage::ZoneChange { .. } => {
                model.feed = None;
                model.cast_requests.clear();
                model.commands = None;
                view.close_frame();
                view.hide(COMMANDS);
            }
            ServerMessage::CompanionCommandResult { code, detail, .. } if *code != CompanionCode::Ok => {
                let code = code_name(*code);
                let text = if let Some(detail) = detail {
                    Some(data.detail_text(detail))
                } else {
                    let default_id = format!("fam.codes.{code}");
                    let id = profile
                        .get("fam.codes")
                        .and_then(|values| field(values, code))
                        .and_then(string)
                        .unwrap_or(&default_id);
                    views::localize(&data, id, &[])
                };
                if views::list(profile, "fam.box_codes").any(|name| name == code) {
                    boxed = text;
                } else if let Some(text) = text {
                    core.notices.push(Notice { text, colour: RED });
                }
            }
            ServerMessage::FamiliarFeedResult {
                seq,
                code,
                gain,
                satiety,
                detail,
            } => {
                if model.feed_result(*seq, (*code == ItemCode::Ok).then_some(*satiety)) {
                    if *code == ItemCode::Ok {
                        let value = views::percent(profile, data.language, "fam.percent_format", *gain);
                        line(core, &data, "fed", &[("value", Value::Text(&value))], 0xffffffff);
                        event = Some("familiar_fed");
                    } else if let Some(detail) = detail {
                        core.detail(&data, detail, data.fail_colour());
                    } else {
                        core.fail(&data, *code);
                    }
                }
            }
            ServerMessage::FamiliarProgress {
                id, change, levelled, ..
            } if model.own == Some(*id) => {
                if *change != 0 {
                    line(
                        core,
                        &data,
                        if *change > 0 {
                            "experience"
                        } else {
                            "experience_lost"
                        },
                        &[("value", Value::UInt(change.unsigned_abs()))],
                        ordinary,
                    );
                }
                if *levelled {
                    level_effect = Some((*id, data.player.nation));
                }
            }
            ServerMessage::AttackResult {
                attacker,
                target,
                damage,
                ..
            } if model.own == Some(*attacker) && *damage > 0 => {
                let name = target_name(*target);
                line(
                    core,
                    &data,
                    "hit",
                    &[
                        ("target", Value::Text(&name)),
                        ("value", Value::UInt(u64::from(*damage))),
                    ],
                    0xffffffff,
                );
            }
            ServerMessage::SkillEffect {
                caster: Some(id),
                entries,
                ..
            } if model.own == Some(*id) => {
                for hit in entries
                    .iter()
                    .filter(|hit| hit.hp < 0 || hit.hp > 0 && hit.target != *id)
                {
                    let name = target_name(hit.target);
                    let (key, colour) = if hit.hp < 0 {
                        ("hit", 0xffffffff)
                    } else {
                        ("healed", ordinary)
                    };
                    line(
                        core,
                        &data,
                        key,
                        &[
                            ("target", Value::Text(&name)),
                            ("value", Value::UInt(u64::from(hit.hp.unsigned_abs()))),
                        ],
                        colour,
                    );
                }
            }
            ServerMessage::EntityMove { id, .. } if model.own == Some(*id) => {
                model.idle_since = Some(self.time.now);
            }
            _ => {}
        }
        let milestone = before != progress(model);
        if let Some((id, nation)) = level_effect {
            hud.nation_effect("familiar_level_up", id, nation);
        }
        if let Some(text) = boxed {
            self.post_item_box(REFUSAL, text, MessageStyle::Ok);
        }
        if let Some(event) = event {
            self.familiar_event(event);
        }
        if milestone {
            self.nqp_milestone();
        }
        self.refresh_familiars();
        self.item_notices();
    }

    /// FAM-022, FAM-092: a familiar helper event goes through the helper-event path whether or not
    /// `fam.helper.events` lists it; the list is the set the FAM-090 gate covers, not a filter (Q-1571).
    pub(crate) fn familiar_event(&mut self, event: &str) {
        self.enqueue_helper_event(event, None);
    }

    /// FAM-090: without an own familiar the events of `fam.helper.events` are not raised, whatever
    /// raises them (a `hlp.events` row may name one).
    pub(crate) fn familiar_event_withheld(&self, event: &str) -> bool {
        self.hud
            .as_ref()
            .is_none_or(|hud| hud.items.familiars.own.is_none())
            && views::list(&self.content.profile, "fam.helper.events").any(|key| key == event)
    }

    /// FAM-032A (Q-2416): the model inputs for the own familiar's model in the area `fam.model_area` names on the
    /// familiar page that shows: the model the world gives the familiar (its entity's look and scale), or, before its
    /// entity is known, its companion kind's template's look and scale; dressed, as the world dresses an NPC, with its
    /// template's `weapon_right` and `weapon_left` in the hand slots (ITM-084). It stands facing the camera turned by
    /// `fam.preview.turn` (Q-2567), or without it `iwn.preview.turn`, with no control to turn it, framed and lit as
    /// IWN-023's other area models. None without a familiar out, a matching worn familiar item or a shown model area.
    pub fn familiar_character_preview(&self) -> Option<crate::items::preview::PreviewRequest> {
        use cs_profile::engine::{
            companion_tables::COMPANION_KINDS, familiar_profile::MODEL_PAGES, items::EQUIPMENT_SLOTS,
            items_ui::FamiliarPreview, npcs::NPC_TEMPLATES,
        };
        use cs_world::{
            entities::looks::template_hands,
            items::{EquipmentSlots, outfit::WornWear},
            looks::LookSource,
        };

        if self.screen() != Screen::World {
            return None;
        }
        let hud = self.hud.as_ref()?;
        let bindings = &hud.windows.m13;
        let familiars = &hud.items.familiars;
        let pet = familiars.own()?;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let rect = MODEL_PAGES.iter().find_map(|&page| {
            let window = bindings
                .id(&self.ui.windows, page)
                .and_then(|id| self.ui.windows.window(id))
                .filter(|window| window.visible())?;
            let area = views::model_area(&hud.items.core, &data, pet, (&window.tree, bindings), page)?;
            Some(window.tree.node(area)?.rect)
        })?;
        let settings = FamiliarPreview::for_familiar(&self.content.profile)?;
        let entity = familiars.own.and_then(|id| self.world_entities()?.get(id));
        let templates = self.content.tables.get(NPC_TEMPLATES);
        let (source, template) = if let Some(entity) = entity {
            (
                entity.look_source(None),
                templates.and_then(|table| table.get(entity.template)),
            )
        } else {
            let template = self
                .content
                .tables
                .get(COMPANION_KINDS)?
                .get(u32::from(pet.kind))
                .and_then(|row| views::number(row, "template"))?;
            let row = templates?.get(template)?;
            let scale = match row.get("scale") {
                Some(cs_formats::table::Value::F32(scale)) => scale,
                _ => 1.0,
            };
            (
                LookSource::Npc {
                    template_look: views::number(row, "look"),
                    scale,
                },
                Some(row),
            )
        };
        // As the world dresses an NPC: its template's hands, not the entity's equipment.
        let hand = |key| template.and_then(|row| views::number(row, key));
        let equipment = template_hands(
            &EquipmentSlots::from_table(self.content.tables.get(EQUIPMENT_SLOTS)),
            hand("weapon_right"),
            hand("weapon_left"),
        );
        Some(crate::items::preview::PreviewRequest {
            rect,
            angle: settings.turn.to_radians(),
            dressing: crate::items::preview::Dressing {
                source,
                equipment,
                cloak: None,
                wear: WornWear::Unknown,
            },
            portrait: None,
        })
    }

    /// FAM-022 and FAM-002: the world screen's windows are made again at each screen change, and a familiar summoned
    /// while the zone loads (its `CompanionInfo` came before the world screen) opens `familiar_bar`, with the saved
    /// bar, and `familiar_vitals` here. The bar takes its saved place and dock again (FAM-051).
    pub(crate) fn enter_familiar_windows(&mut self) {
        let Some(hud) = &mut self.hud else { return };
        let model = &mut hud.items.familiars;
        model.bar_restored = false;
        if model.own.is_none() {
            return;
        }
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let focus = view.ui.focused();
        for name in [BAR, VITALS] {
            if let Some(id) = view.id(name)
                && !view.visible(name)
            {
                view.ui.show(id, true);
            }
        }
        if let Some(focus) = focus {
            view.ui.focus(focus);
        }
        view.anchor_vitals(&self.content.profile);
        model.last_bars = [None; 4];
        self.refresh_familiars();
    }

    pub(crate) fn refresh_familiars(&mut self) {
        // FAM-121: the filter goes once the world screen takes requests; one due while the zone loads waits for it.
        let requests_open = self.world_requests_open();
        let filter = (
            self.current_setting("familiar.loot_stackable")
                .and_then(toml::Value::as_bool)
                .unwrap_or(true),
            self.current_setting("familiar.loot_min_value")
                .and_then(toml::Value::as_integer)
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or_default(),
        );
        let Some(hud) = &mut self.hud else { return };
        let profile = &self.content.profile;
        let options = Options::from_profile(profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let model = &mut hud.items.familiars;
        let core = &mut hud.items.core;
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let mut send_filter = false;
        let idle = model
            .idle_since
            .is_some_and(|since| self.time.now - since >= profile.float("fam.idle_time").unwrap_or(300.0));
        if idle {
            model.idle_since = Some(self.time.now);
        }
        if view.visible(FRAME) {
            view.page(model.page, profile);
        } else {
            for page in Page::ALL {
                if view.visible(page.window()) {
                    view.hide(page.window());
                }
            }
        }
        if !model.bar_restored
            && self.settings.store.character_ready()
            && view.visible(BAR)
            && let Some(id) = view.id(BAR)
        {
            let row = self
                .settings
                .store
                .effective(WINDOW_STATE)
                .and_then(|value| value.value.get(BAR));
            view.restore_bar(id, model, profile, row);
            model.bar_restored = true;
        }
        view.follow_bar(model.dock, model.bar_layout);
        if !view.visible(ITEMS)
            || model.feed.is_some_and(|(at, serial)| {
                !core.copy.slots.get(&at).is_some_and(|item| item.serial == serial)
            })
        {
            model.feed = None;
        }
        let pending_feed = model.feed.is_some();
        let bar_layout = model.bar_layout;
        let (mut bars, mut skill_page, hover) = (model.last_bars, model.skill_page, model.skill_hover);
        if let Some(pet) = model.own() {
            for window in [VITALS, Page::State.window()] {
                view.values(window, &data, pet, true);
                view.bars(window, &data, pet, (window == VITALS).then_some(&mut bars));
            }
            let state = Page::State.window();
            view.text(state, "txt_attack", pet.attack.to_string());
            view.text(state, "txt_defence", pet.defence.to_string());
            for index in 0..8 {
                view.text(
                    state,
                    &format!("txt_resist_{index}"),
                    pet.resists.get(index).map(u16::to_string).unwrap_or_default(),
                );
            }
            view.state_effects(state, data.profile);
            view.hidden(state, "img_familiar", true);
            view.clamp_vitals();
            for index in 0..2 {
                let group = format!("group_layout_{index}");
                view.hidden(BAR, &group, index != bar_layout);
                if let Some(node) = view.node(BAR, &group)
                    && let Some(node) = view
                        .id(BAR)
                        .and_then(|id| view.ui.window_mut(id))
                        .and_then(|window| window.tree.node_mut(node))
                {
                    node.pointer_children = true;
                }
                for &(stance, path) in STANCES {
                    view.hidden(BAR, &format!("{group}/btn_stance_{path}"), stance != pet.stance);
                }
            }
            let count_effect =
                cs_profile::engine::hud::TextEffect::from_profile(data.profile, "fam.bar.count_effect");
            for (index, skill) in model.slots.iter().enumerate() {
                let count = skill
                    .and_then(|id| crate::items::hotkey::skill_row(&data, id))
                    .and_then(|row| views::number(row, "item"))
                    .map(|item| views::skill_count(core, &data, item).to_string())
                    .unwrap_or_default();
                for layout in 0..2 {
                    let path = format!("group_layout_{layout}/txt_count_{index}");
                    view.text(BAR, &path, count.clone());
                    view.text_effect(BAR, &path, count_effect);
                }
            }
            view.skill_page(&data, pet, &mut skill_page, hover);
            view.hidden(ITEMS, "group_feed_confirm", !pending_feed);
            if let Some(id) = view.id(ITEMS) {
                if let Some(group) = view.node(ITEMS, "group_feed_confirm")
                    && let Some(group) = view
                        .ui
                        .window_mut(id)
                        .and_then(|window| window.tree.node_mut(group))
                {
                    group.pointer_children = true;
                }
                for cell in views::cells(core, &data, view.bindings, id) {
                    core.refresh_cell(view.ui, &data, &cell);
                }
            }
            if requests_open && model.loot_filter != Some(filter) {
                model.loot_filter = Some(filter);
                send_filter = true;
            }
        }
        model.last_bars = bars;
        model.skill_page = skill_page;
        if let Some(pet) = model.commands.and_then(|id| model.companion(id)) {
            view.commands(&data, pet);
        }
        if send_filter
            && !self.send_familiar(Request::FamiliarLootFilter {
                stackable: filter.0,
                min_value: filter.1,
                enabled: true,
            })
            && let Some(hud) = &mut self.hud
        {
            hud.items.familiars.loot_filter = None;
        }
        if idle {
            self.familiar_event("familiar_idle");
        }
    }

    pub(crate) fn advance_familiar_casts(&mut self, geometry: &impl MovementWorld, scene: &impl PickScene) {
        let Some(hud) = &mut self.hud else { return };
        let model = &mut hud.items.familiars;
        let requests = std::mem::take(&mut model.cast_requests);
        let automatic = model.own().and_then(|pet| pet.target).and_then(|target| {
            (self.time.now >= model.next_automatic && !model.automatic.is_empty()).then(|| {
                let skills: Vec<_> = model
                    .automatic
                    .iter()
                    .filter_map(|index| model.slots.get(*index).copied().flatten())
                    .collect();
                (target, skills)
            })
        });
        if let Some((target, skills)) = automatic
            && self.familiar_target_alive(target)
            && skills
                .into_iter()
                .any(|skill| self.cast_familiar_skill(skill, Some(target), true, geometry, scene))
            && let Some(hud) = &mut self.hud
        {
            let interval = self.content.profile.float("fam.bar.auto_interval").unwrap_or(0.1);
            hud.items.familiars.next_automatic = self.time.now + interval;
        }
        for (skill, selected, quiet) in requests {
            self.cast_familiar_skill(skill, selected, quiet, geometry, scene);
        }
    }

    fn familiar_target_alive(&self, id: EntityId) -> bool {
        self.world_entities
            .as_ref()
            .and_then(|world| world.store.get(id))
            .is_some_and(|entity| entity.life == Life::Alive)
    }

    pub(crate) fn toggle_familiar(&mut self, toggle: bool) {
        if self.trade_active() {
            self.note_window_refusal(FRAME, "familiar window is unavailable during a trade");
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let profile = &self.content.profile;
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let visible = |name: &str| {
            view.ui
                .named_window(name)
                .and_then(|id| view.ui.window(id))
                .is_some_and(|window| window.accepts_input())
        };
        if views::list(profile, "fam.window.blocked_by").any(visible) {
            self.note_window_refusal(FRAME, "fam.window.blocked_by");
            return;
        }
        let close_only = views::list(profile, "fam.window.close_only_by").any(visible);
        if hud.items.familiars.own.is_none() {
            let options = Options::from_profile(profile);
            let data = data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            );
            notice(
                &mut hud.items.core,
                &data,
                "fam.texts.none",
                profile.get("fam.texts.none"),
                &[],
                RED,
            );
            self.item_notices();
            self.note_window_refusal(FRAME, "character has no summoned familiar");
        } else if view.visible(FRAME) {
            if toggle || close_only {
                view.close_frame();
                hud.items.familiars.feed = None;
            }
        } else if !close_only && let Some(frame) = view.id(FRAME) {
            for name in views::list(profile, "fam.window.closes") {
                if let Some(id) = view.ui.named_window(name) {
                    view.ui.hide(id);
                }
            }
            view.ui.show(frame, false);
            view.page(hud.items.familiars.page, profile);
            view.ui.focus(frame);
        } else if close_only {
            self.note_window_refusal(FRAME, "fam.window.close_only_by");
        }
    }

    pub(crate) fn companion_commands_uses_enter(&self, frame: &UiFrame) -> bool {
        // FAM-070: Enter belongs to the focused list, including when no row is selected.
        let Some(hud) = &self.hud else { return false };
        hud.items.familiars.commands.is_some()
            && self
                .ui
                .windows
                .focused_target()
                .is_some_and(|focused| hud.windows.m13.id(&self.ui.windows, COMMANDS) == Some(focused))
            && frame
                .unhandled_keyboard
                .iter()
                .any(|key| key_pressed(key, NamedKey::Enter))
    }

    pub(crate) fn toggle_companion_commands(&mut self) {
        let Some(target) = self.familiar_selection() else {
            return;
        };
        if self.trade_active() {
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let model = &mut hud.items.familiars;
        let profile = &self.content.profile;
        let Some(pet) = model.companion(target) else {
            return;
        };
        let role = match pet.role {
            CompanionRole::Familiar => "familiar",
            CompanionRole::Guard => "guard",
        };
        if !views::list(profile, "fam.commands.roles").any(|name| name == role)
            || model.own.is_some()
                && profile
                    .bool("fam.commands.only_without_familiar")
                    .unwrap_or(false)
        {
            return;
        }
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        if view.visible(COMMANDS) && model.commands == Some(target) {
            view.hide(COMMANDS);
            model.commands = None;
        } else if let Some(id) = view.id(COMMANDS) {
            model.commands = Some(target);
            view.ui.show(id, false);
            if let Some(node) = view.node(COMMANDS, "list_commands")
                && let Some(ControlState::List(list)) = view
                    .ui
                    .window_mut(id)
                    .and_then(|window| window.tree.node_mut(node))
                    .map(|node| &mut node.control)
            {
                list.set_selected(None);
                list.set_first_row(0);
            }
        }
        self.refresh_familiars();
    }

    pub(crate) fn familiar_chat_command(&mut self, arg: &str) {
        let Some((command, stance)) = views::parse_command(arg) else {
            return;
        };
        let selection = self.familiar_selection();
        let Some(hud) = &mut self.hud else { return };
        if let Some(id) = hud.items.familiars.command_target(selection, command, stance) {
            self.familiar_command(id, command, stance, None);
        } else {
            let options = Options::from_profile(&self.content.profile);
            let data = data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            );
            let value = data
                .profile
                .get("fam.codes")
                .and_then(|values| field(values, "none"));
            notice(&mut hud.items.core, &data, "fam.codes.none", value, &[], RED);
            self.item_notices();
        }
    }

    fn familiar_selection(&self) -> Option<EntityId> {
        match self.world_target()? {
            Selection::Entity(id) => Some(id),
            _ => None,
        }
    }

    fn familiar_command(
        &mut self,
        companion: EntityId,
        command: CompanionCommand,
        stance: Option<Stance>,
        status: Option<u32>,
    ) {
        let selection = self.familiar_selection();
        let target = if command == CompanionCommand::Attack {
            let Some(target) = selection else { return };
            Some(target)
        } else {
            None
        };
        let Some(hud) = &mut self.hud else { return };
        let seq = hud.items.core.sequence();
        self.send_familiar(Request::CompanionCommand {
            seq,
            companion,
            command,
            stance,
            target,
            status,
        });
    }

    pub(super) fn send_familiar(&mut self, message: Request) -> bool {
        match self.send_m13(message) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "companion request could not be sent");
                false
            }
        }
    }

    pub(crate) fn familiar_bar_after_input(&mut self, released: bool) {
        let Some(hud) = &mut self.hud else { return };
        let snap = self
            .content
            .profile
            .int("fam.bar.snap")
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(10);
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        if let Some(position) = view.bar_drag(&mut hud.items.familiars, &self.content.profile, released, snap)
        {
            self.save_familiar_bar_window(Some(position));
        }
    }

    /// FAM-051 (Q-2246): with `fam.bar.turn_with_hotkeys`, a change of the hotkey bar's layout (SKC-036) makes a
    /// docked bar's next layout current and turns its side: above to right and back, below to left and back.
    pub(crate) fn familiar_bar_hotkeys_turned(&mut self) {
        if !self
            .content
            .profile
            .bool("fam.bar.turn_with_hotkeys")
            .unwrap_or_default()
        {
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let model = &mut hud.items.familiars;
        let Some(side) = model.dock else { return };
        let view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let next = 1 - model.bar_layout;
        if view.node(BAR, &format!("group_layout_{next}")).is_some() {
            model.bar_layout = next;
        }
        model.dock = Some(side.turned());
        self.save_familiar_bar_window(None);
        self.refresh_familiars();
    }

    fn save_familiar_bar_window(&mut self, position: Option<[i32; 2]>) {
        let Some(hud) = &self.hud else { return };
        let model = &hud.items.familiars;
        let mut windows = self
            .settings
            .store
            .effective(WINDOW_STATE)
            .and_then(|entry| entry.value.as_table())
            .cloned()
            .unwrap_or_default();
        let mut row = windows
            .get(BAR)
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_default();
        row.insert("layout".into(), toml::Value::Integer(model.bar_layout as i64));
        if let Some(dock) = model.dock {
            row.insert("dock".into(), dock.setting());
        } else {
            row.remove("dock");
        }
        if let Some([x, y]) = position {
            row.insert("x".into(), toml::Value::Integer(x.into()));
            row.insert("y".into(), toml::Value::Integer(y.into()));
        }
        let row = toml::Value::Table(row);
        if windows.get(BAR) != Some(&row) {
            windows.insert(BAR.into(), row);
            self.save_hud_setting(WINDOW_STATE, toml::Value::Table(windows));
        }
    }

    pub(crate) fn familiar_input(&mut self, frame: &UiFrame) -> bool {
        if self.screen() != Screen::World || self.trade_active() {
            return false;
        }
        let actions = &self.input.frame.actions;
        let Some(hud) = &mut self.hud else { return false };
        let profile = &self.content.profile;
        let options = Options::from_profile(profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let model = &mut hud.items.familiars;
        let core = &mut hud.items.core;
        let mut view = View {
            ui: &mut self.ui.windows,
            bindings: &hud.windows.m13,
        };
        let focused = view.ui.focused_target();
        let bindings = view.bindings;
        let click = |window: &str, path: &str| {
            bindings
                .control(window, path)
                .is_some_and(|id| clicked(frame, id))
        };
        let cursor = frame.input.cursor;
        core.cursor = cursor;
        let over = cursor.and_then(|point| core::window_at(view.ui, point, |_| true));
        let over_items = over.is_some() && over == view.id(ITEMS);
        let mut request = None;
        let mut command = None;
        let mut effects = Vec::new();
        let mut cast = None;
        let mut save_bar = false;
        let mut used = false;
        let original_layout = model.bar_layout;
        if click(FRAME, "btn_close") {
            view.close_frame();
            model.feed = None;
            core.track_visibility(view.ui);
            self.refresh_familiars();
            return true;
        }
        if let Some((at, serial)) = model.feed {
            if click(ITEMS, FEED_CONTROLS[2]) {
                model.feed = None;
                if let Some(id) = model.own
                    && core.copy.slots.get(&at).is_some_and(|item| item.serial == serial)
                    && model.feeding.is_none()
                {
                    let seq = core.sequence();
                    model.feeding = Some((seq, id));
                    request = Some(Request::FamiliarFeed {
                        seq,
                        at: pos(at),
                        serial,
                    });
                }
            } else if click(ITEMS, FEED_CONTROLS[3]) {
                model.feed = None;
            }
            if let Some(request) = request
                && !self.send_familiar(request)
                && let Some(hud) = &mut self.hud
            {
                hud.items.familiars.feeding = None;
            }
            self.refresh_familiars();
            return true;
        } else {
            for page in Page::ALL {
                if click(FRAME, &format!("btn_{}", page.name())) {
                    model.page = page;
                    model.skill_hover = None;
                    used = true;
                }
            }
        }
        let hotkey = actions
            .iter()
            .any(|key| key.starts_with("hotkey:") || key.starts_with("familiar_bar:"));
        if view.visible(COMMANDS) && (click(COMMANDS, "btn_close") || hotkey) {
            view.hide(COMMANDS);
            model.commands = None;
            used |= !hotkey;
        } else if let Some(id) = model.commands
            && let Some(pet) = model.companion(id)
            && let Some(node) = view.node(COMMANDS, "list_commands")
        {
            let row = frame
                .events
                .iter()
                .find_map(|event| match event {
                    UiEvent::RowDoubleClick { node: target, row } if *target == node => Some(*row),
                    _ => None,
                })
                .or_else(|| {
                    if focused != view.id(COMMANDS) {
                        return None;
                    }
                    let window = view.ui.window_mut(focused?)?;
                    let ControlState::List(list) = &mut window.tree.node_mut(node)?.control else {
                        return None;
                    };
                    for key in &frame.unhandled_keyboard {
                        if key_pressed(key, NamedKey::Enter) {
                            return list.selected();
                        }
                        let step = [
                            (NamedKey::ArrowUp, -1),
                            (NamedKey::ArrowDown, 1),
                            (NamedKey::PageUp, -5),
                            (NamedKey::PageDown, 5),
                        ]
                        .into_iter()
                        .find_map(|(name, step)| key_pressed(key, name).then_some(step));
                        if let Some(step) = step
                            && !list.rows().is_empty()
                        {
                            let next = list
                                .selected()
                                .map_or(0, |index| index.saturating_add_signed(step))
                                .min(list.rows().len() - 1);
                            list.set_selected(Some(next));
                            list.set_first_row(next);
                        }
                    }
                    None
                });
            if let Some((_, action, stance)) =
                row.and_then(|row| views::commands(&data, pet).get(row).cloned())
            {
                command = Some((id, action, stance, None));
                used = true;
            }
        }
        if let Some(id) = model.own
            && let Some(pet) = model.companion(id)
        {
            let layout = model.bar_layout;
            let group = format!("group_layout_{layout}");
            let pressed = actions
                .iter()
                .filter_map(|action| action.strip_prefix("familiar_bar:"))
                .filter_map(|index| index.parse::<usize>().ok()?.checked_sub(1))
                .filter_map(|index| views::list(profile, "fam.bar.keys").nth(index))
                .next();
            let attack = click(BAR, &format!("{group}/btn_attack")) || pressed == Some("attack");
            let stance = click(BAR, &format!("{group}/btn_stance_{}", stance_name(pet.stance)))
                || pressed == Some("stance_next");
            // FAM-051 (Q-2246): a docked bar keeps its layout when the next one doesn't dock to its side.
            let switch_layout = click(BAR, &format!("{group}/btn_layout"))
                && view.node(BAR, &format!("group_layout_{}", 1 - layout)).is_some()
                && model.dock.is_none_or(|side| side.allowed(profile, 1 - layout));
            if attack {
                command = Some((id, CompanionCommand::Attack, None, None));
                used = true;
            } else if stance {
                if let Some(next) = next_stance(&data, core, pet.stance, &pet.stances) {
                    command = Some((id, CompanionCommand::Stance, Some(next), None));
                }
                used = true;
            } else if frame.input.left.double
                && over.is_some()
                && over == view.id(VITALS)
                && let Some(status) = cursor.and_then(|point| view.status_at(&data, pet, point))
            {
                command = Some((
                    id,
                    CompanionCommand::CancelStatus,
                    None,
                    Some(u32::from(status.status)),
                ));
                used = true;
            }
            if switch_layout {
                model.bar_layout = 1 - layout;
                used = true;
            }
            let limit = data.integer("fam.bar.slots", 8) as usize;
            let hit_slot = cursor
                .filter(|_| over.is_some() && over == view.id(BAR))
                .and_then(|point| view.bar_slot_at(limit, layout, point));
            let key_slot = pressed
                .and_then(|key| key.strip_prefix("slot:"))
                .and_then(|index| index.parse::<usize>().ok())
                .filter(|index| {
                    *index < limit && view.node(BAR, &format!("{group}/area_slot_{index}")).is_some()
                });
            if let Some(index) = key_slot {
                cast = model.slots.get(index).copied().flatten();
            }
            if let Some(index) = hit_slot {
                let skill = model.slots.get(index).copied().flatten();
                if frame.input.right.release
                    && skill
                        .and_then(|id| crate::items::hotkey::skill_row(&data, id))
                        .is_some_and(|row| {
                            row.get("familiar_auto") == Some(cs_formats::table::Value::Bool(true))
                        })
                    && !model.automatic.remove(&index)
                {
                    model.automatic.insert(index);
                }
                if frame.input.left.press {
                    model.drag_skill = skill.map(|id| (Some(index), id));
                }
                if frame.input.left.release
                    && let Some(hand) = core.hand.take()
                {
                    let current = core
                        .item(hand.cell.source)
                        .is_some_and(|item| item.serial == hand.item.serial);
                    if current {
                        let skill = crate::items::hotkey::item_skill(&data, hand.item.item).filter(|id| {
                            crate::items::hotkey::skill_row(&data, *id)
                                .is_some_and(|row| views::name(row, "caster") == Some("familiar"))
                        });
                        if let Some(skill) = skill
                            && let Some(slot) = model.slots.get_mut(index)
                        {
                            *slot = Some(skill);
                            model.automatic.remove(&index);
                            save_bar = true;
                        } else {
                            notice(
                                core,
                                &data,
                                "fam.texts.not_familiar_skill",
                                profile.get("fam.texts.not_familiar_skill"),
                                &[],
                                RED,
                            );
                        }
                    }
                }
                used |= frame.input.left.press
                    || frame.input.left.release
                    || frame.input.right.press
                    || frame.input.right.release;
            }
            if frame.input.left.release
                && let Some((source, skill)) = model.drag_skill.take()
            {
                if let Some(index) = hit_slot
                    && source == Some(index)
                {
                    cast = Some(skill);
                } else {
                    if let Some(index) = source
                        && let Some(slot) = model.slots.get_mut(index)
                    {
                        *slot = None;
                        model.automatic.remove(&index);
                        save_bar = true;
                    }
                    if let Some(index) = hit_slot
                        && let Some(slot) = model.slots.get_mut(index)
                    {
                        *slot = Some(skill);
                        model.automatic.remove(&index);
                        save_bar = true;
                    }
                }
                used = true;
            }
            if let Some(pet) = model.own()
                && let Some(id) = view.id(SKILLS)
                && over == Some(id)
            {
                let limit = data.integer("fam.skills.per_page", 10) as usize;
                let rows = views::known_skills(&data, pet);
                let level = pet.level;
                let page = model.skill_page;
                let last = rows.len().saturating_sub(1) / limit;
                let previous = click(SKILLS, "btn_prev") || frame.input.wheel[1] > 0.0;
                let next = click(SKILLS, "btn_next") || frame.input.wheel[1] < 0.0;
                let hover = cursor.and_then(|point| {
                    (0..limit).find(|n| {
                        view.node(SKILLS, &format!("area_skill_{n}"))
                            .and_then(|node| view.ui.window(id)?.tree.node(node))
                            .is_some_and(|node| core::hit(node.rect, point))
                    })
                });
                model.skill_page = if previous {
                    page.saturating_sub(1)
                } else if next {
                    (page + 1).min(last)
                } else {
                    page
                };
                // FAM-035: a page change clears the previous page's hover text.
                let hovered = hover
                    .filter(|_| model.skill_page == page)
                    .and_then(|n| rows.get(model.skill_page * limit + n));
                model.skill_hover = hovered.map(|(id, _)| *id);
                if let Some(&(id, row)) = hovered
                    && views::number(row, "required").unwrap_or_default() <= u32::from(level)
                {
                    if frame.input.left.press {
                        model.drag_skill = Some((None, id));
                        used = true;
                    } else if frame.input.right.release {
                        let slots = data.integer("fam.bar.slots", 8) as usize;
                        if let Some(index) = (0..slots).find(|index| {
                            model.slots.get(*index) == Some(&None)
                                && view.node(BAR, &format!("{group}/area_slot_{index}")).is_some()
                        }) && let Some(slot) = model.slots.get_mut(index)
                        {
                            *slot = Some(id);
                            save_bar = true;
                        }
                        used = true;
                    }
                }
            } else {
                model.skill_hover = None;
            }
        }
        if !used
            && let Some(window) = view.id(ITEMS).filter(|id| {
                view.visible(ITEMS)
                    && (over_items
                        || core.hand.as_ref().is_some_and(|hand| hand.cell.window == *id)
                            && frame.input.left.release)
            })
        {
            let cells = views::cells(core, &data, view.bindings, window);
            let hit = cursor.and_then(|point| {
                cells.iter().find(|cell| {
                    view.ui
                        .window(window)
                        .and_then(|window| window.tree.node(cell.node))
                        .is_some_and(|node| over_items && core::hit(node.rect, point))
                })
            });
            let to = hit.and_then(|cell| match cell.source {
                Source::Place(at) => Some(at),
                _ => None,
            });
            let over_feed = cursor.is_some_and(|point| {
                view.node(ITEMS, "area_feed")
                    .and_then(|node| view.ui.window(window)?.tree.node(node))
                    .is_some_and(|node| over_items && core::hit(node.rect, point))
            });
            let hand_cell = |_: &str, role| cells.iter().find(|cell| cell.role == role).map(|cell| cell.node);
            match core.gesture(view.ui, &data, hand_cell, &frame.input, hit.cloned(), true) {
                Gesture::Drop(hand) => {
                    if let Source::Place(from) = hand.cell.source
                        && core
                            .copy
                            .slots
                            .get(&from)
                            .is_some_and(|item| item.serial == hand.item.serial)
                    {
                        if over_feed
                            && model.feeding.is_none()
                            && FEED_CONTROLS.iter().all(|path| view.node(ITEMS, path).is_some())
                            && area_kind(core, &data, from) == Some(AreaKind::Bag)
                            && data
                                .item(hand.item.item)
                                .and_then(|view| view.get("familiar_food"))
                                .and_then(|value| value.as_u32())
                                .is_some_and(|food| food > 0)
                        {
                            model.feed = Some((from, hand.item.serial));
                        } else if let Some(to) = to {
                            effects.extend(move_item(core, &data, window, from, to));
                        }
                    }
                    used = true;
                }
                Gesture::Right(cell, item) => {
                    if let Source::Place(from) = cell.source {
                        let areas = core.copy.areas(&data);
                        let kind = if area_kind(core, &data, from) == Some(AreaKind::Bag) {
                            AreaKind::Companion
                        } else {
                            AreaKind::Bag
                        };
                        let options: Vec<_> = areas.into_iter().filter(|area| area.kind == kind).collect();
                        let to = if kind == AreaKind::Bag {
                            moves::first_free(&data, &options, &core.copy.slots, &item)
                        } else {
                            options
                                .iter()
                                .flat_map(|area| (0..area.size).map(|index| (area.id, index)))
                                .find(|&to| {
                                    moves::plan_move(&data, &core.copy, from, to)
                                        .is_ok_and(|plan| plan.is_some())
                                })
                        };
                        if let Some(to) = to {
                            effects.extend(move_item(core, &data, window, from, to));
                        }
                    }
                    used = true;
                }
                Gesture::Picked => used = true,
                Gesture::None => {
                    used = over_items
                        && [frame.input.left, frame.input.right]
                            .into_iter()
                            .any(|button| button.press || button.release || button.held)
                }
            }
        }
        let saved = save_bar.then(|| {
            toml::Value::Array(
                model
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(index, skill)| {
                        Some(toml::Value::Table(toml::Table::from_iter([
                            ("slot".into(), toml::Value::Integer(index as i64)),
                            ("skill".into(), toml::Value::Integer(i64::from((*skill)?))),
                        ])))
                    })
                    .collect(),
            )
        });
        if original_layout != model.bar_layout {
            self.save_familiar_bar_window(None);
        }
        if let Some(saved) = saved {
            self.save_hud_setting("state.familiar_bar", saved);
        }
        if let Some(skill) = cast {
            let selected = self.familiar_selection();
            let attacking = self
                .hud
                .as_ref()
                .and_then(|hud| hud.items.familiars.own())
                .and_then(|pet| pet.target)
                .is_some_and(|id| self.familiar_target_alive(id));
            if let Some(hud) = &mut self.hud {
                hud.items
                    .familiars
                    .cast_requests
                    .push((skill, selected, attacking));
            }
        }
        if let Some((id, action, stance, status)) = command {
            self.familiar_command(id, action, stance, status);
        }
        self.item_effects_checked(effects);
        self.refresh_familiars();
        used
    }
}

fn clicked(frame: &UiFrame, id: NodeId) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node } if *node == id))
}

fn area_kind(core: &Core, data: &Data<'_>, place: Place) -> Option<AreaKind> {
    core.copy
        .areas(data)
        .iter()
        .find(|area| area.id == place.0)
        .map(|area| area.kind)
}

fn move_item(
    core: &mut Core,
    data: &Data<'_>,
    window: cs_ui::windows::WindowId,
    from: Place,
    to: Place,
) -> Option<Effect> {
    let source = area_kind(core, data, from)?;
    let target = area_kind(core, data, to)?;
    if source == target
        || ![source, target].contains(&AreaKind::Companion)
        || ![source, target].contains(&AreaKind::Bag)
    {
        return None;
    }
    let plan = moves::plan_move(data, &core.copy, from, to).ok()??;
    let serial = core.copy.slots.get(&from)?.serial;
    let seq = core.sequence();
    Some(Effect::Request {
        message: ClientMessage::ItemMove {
            seq,
            from: pos(from),
            to: pos(plan.to),
            serial,
            count: 0,
        },
        seq,
        window,
        preview: Default::default(),
        sound: None,
    })
}

fn next_stance(data: &Data<'_>, core: &Core, current: Stance, available: &[Stance]) -> Option<Stance> {
    let configured: Vec<_> = views::list(data.profile, "fam.bar.stance_cycle")
        .filter_map(parse_stance)
        .filter(|stance| available.contains(stance))
        .collect();
    let cycle = if configured.is_empty() {
        available
    } else {
        &configured
    };
    let start = cycle
        .iter()
        .position(|stance| *stance == current)
        .map_or(0, |n| n + 1);
    cycle
        .iter()
        .cycle()
        .skip(start)
        .take(cycle.len())
        .copied()
        .find(|stance| {
            if *stance == current {
                return false;
            }
            if *stance != Stance::Loot {
                return true;
            }
            let Some(condition) = data
                .profile
                .str("familiars.loot_supply")
                .filter(|text| !text.is_empty())
            else {
                return false;
            };
            let areas = core.copy.areas(data);
            areas
                .iter()
                .filter(|area| area.kind == AreaKind::Companion)
                .any(|area| {
                    core.copy
                        .slots
                        .range((area.id, 0)..(area.id, area.size))
                        .any(|(_, item)| moves::item_condition(data, &data.context(item, ITEMS), condition))
                })
        })
}
