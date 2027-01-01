//! Front runtime wiring for skill-window input and NPC reset quotes.

use cs_profile::engine::{
    front::{MessageBehaviour, MessageStyle},
    hud::WindowRole,
    items_ui,
    skills_ui::{HotkeyPolicy, SkillString, Window},
};
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey},
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use super::{FrontRuntime, Screen, roles::PostedBox};
use crate::{
    hud::windows::Lookup,
    items::{core::window_at, inventory::Effect},
    session::messages::{ClientMessage, EntityId, ServerMessage, SkillResetCode},
    skills::window::{NAME, SkillWindow, price_arg, rules::Context},
};

pub(crate) const RESET_BILL: &str = "reset_bill";
const CONFIRM: &str = "skills.reset.confirm";

#[derive(Debug, Clone, Copy)]
pub(crate) enum Reset {
    Waiting {
        npc: EntityId,
        query: bool,
    },
    /// `menu` when the bill opened over the NPC's open menu (NQP-031, Q-2199).
    Bill {
        id: WindowId,
        npc: EntityId,
        price: u64,
        menu: bool,
    },
    Confirm {
        npc: EntityId,
        price: u64,
    },
}

fn perform(npc: EntityId, price: u64) -> ClientMessage {
    ClientMessage::SkillReset {
        npc,
        query: false,
        price,
    }
}

impl FrontRuntime {
    pub(crate) fn toggle_skill_window(&mut self, toggle: bool) {
        let Some(hud) = &mut self.hud else { return };
        let ui = &mut self.ui.windows;
        let Some(id) = hud.windows.id(WindowRole::Skills) else {
            return;
        };
        let Some(window) = ui.window(id).filter(|window| window.tree.root().is_some()) else {
            return;
        };
        if window.visible() && window.accepts_input() {
            if toggle {
                ui.hide(id);
            }
            return;
        }
        if hud.skill_window.options.blocked_by.iter().any(|name| {
            ui.named_window(name)
                .is_some_and(|id| crate::items::core::visible(ui, id))
        }) {
            self.note_window_refusal(NAME, "skills.window.blocked_by");
            return;
        }
        for name in &hud.skill_window.options.closes {
            if let Some(other) = ui.named_window(name).filter(|other| *other != id) {
                ui.hide(other);
            }
        }
        ui.show(id, false);
        hud.skill_window.invalidate(false);
    }

    pub(super) fn refresh_skill_window(&mut self, cursor: Option<CursorPosition>) {
        if self.screen != Screen::World {
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let Some(player) = &self.player else { return };
        let ui = &mut self.ui.windows;

        let (Some(id), Some(bindings)) = (
            hud.windows.id(WindowRole::Skills),
            hud.windows.bindings_for_skill(Window::Skills),
        ) else {
            return;
        };
        // The hover is mouse input, which a message box takes only while it holds the mouse (UIS-052, Q-1842).
        let hover = cursor.filter(|&point| {
            !self.box_pointer.holds
                && hud.items.core.hand.is_none()
                && !hud.items.hotkey.dragging()
                && window_at(ui, point, |_| true) == Some(id)
                && ui.window(id).is_some_and(|window| window.allows_hover())
        });
        let Some(window) = ui.window_mut(id).filter(|window| window.visible()) else {
            hud.items.hotkey.skills.set_sources(None, []);
            return;
        };
        let lookup = Lookup::new(&self.content.profile, WindowRole::Skills, &window.tree, None);
        let control = |tree: &UiTree, name: &str| {
            if let Some(path) = bindings.control(name) {
                return path.iter().try_fold(tree.root()?, |parent, &index| {
                    tree.node(parent)?.children().get(index).copied()
                });
            }
            if bindings.missing.contains(&name.to_ascii_lowercase()) {
                return None;
            }
            lookup.find_text(tree, name)
        };
        let options = items_ui::Options::from_profile(&self.content.profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let context = Context::new(
            &data,
            &hud.items.core.copy,
            player,
            self.world_entities
                .as_ref()
                .and_then(|world| world.store.own_entity()),
            self.content.rules.as_deref(),
            self.input.world.gm_level,
            None,
        );
        if hud.skill_window.dirty {
            hud.skill_window.rebuild(&data);
        }
        hud.skill_window.fill(&mut window.tree, &control, &context, hover);
        // SKC-030 and SKC-031: the page's visible icons are the hotbar's placement and drag sources.
        let first_slot = (0..hud.skill_window.settings.slots)
            .find_map(|index| control(&window.tree, &format!("slot_{index}")));
        hud.items
            .hotkey
            .skills
            .set_sources(first_slot, hud.skill_window.visible_slots());
    }

    /// A focused message box keeps only the keys and the wheel from the window (UIS-050, UIS-052, Q-1842); the front
    /// hides them, and the buttons while a box holds the mouse.
    pub(super) fn skill_window_input(&mut self, frame: &mut UiFrame) {
        if self.screen != Screen::World {
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let ui = &mut self.ui.windows;
        // Q-2199: the bill's buttons close the bill only; a menu under it stays.
        if let Some(Reset::Bill { id, npc, price, .. }) = hud.skill_window.reset {
            if let Some(window) = ui.window(id).filter(|window| window.accepts_input()) {
                let click = |name| {
                    bill_control(&window.tree, name)
                        .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
                };
                if click("btn_ok") || click("btn_cancel") {
                    let accept = click("btn_ok");
                    ui.hide(id);
                    hud.skill_window.reset = None;
                    if accept {
                        let _ = self.send_world(perform(npc, price));
                    }
                    return;
                }
            } else {
                hud.skill_window.reset = None;
            }
        }

        let Some(id) = hud.windows.id(WindowRole::Skills) else {
            return;
        };
        let Some(window) = ui.window(id).filter(|window| window.accepts_input()) else {
            return;
        };
        let state = &mut hud.skill_window;
        if ui.focused_target() == Some(id) {
            self.input.frame.actions.retain(|action| {
                match action.as_str() {
                    "hotkey_page_prev" => state.turn(true),
                    "hotkey_page_next" => state.turn(false),
                    _ => return true,
                }
                false
            });
            let [_, wheel] = frame.input.wheel;
            if wheel != 0.0 && wheel.is_finite() {
                let previous = (wheel > 0.0) == state.settings.wheel_up_previous;
                for _ in 0..wheel.abs().ceil().min(state.page_count() as f32) as usize {
                    state.turn(previous);
                }
                frame.camera_wheel = [0.0; 2];
                self.input.frame.mouse.wheel = [0.0; 2];
            }
        }
        let (close, spend) = state.clicks(
            &window.tree,
            &|_, name| hud.windows.skill_control(ui, Window::Skills, name),
            frame,
        );
        if close {
            ui.hide(id);
        }
        if let Some(page) = spend {
            self.spend_skill_point(page);
        }
    }

    fn spend_skill_point(&mut self, page: u8) {
        let Some(hud) = &self.hud else { return };
        let options = items_ui::Options::from_profile(&self.content.profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        match hud.skill_window.spend(&data, page) {
            Ok(Some(request)) => {
                if self.send_world(request).is_ok()
                    && let Some(hud) = &mut self.hud
                {
                    hud.skill_window.spent(page);
                }
            }
            Ok(None) => {}
            Err(string) => self.skill_information(string, None, true),
        }
    }

    pub(super) fn skill_window_key(
        state: &mut SkillWindow,
        ui: &mut WindowManager,
        event: &KeyboardEvent,
        effects: &mut Vec<Effect>,
    ) -> bool {
        let KeyboardEvent::Key(key) = event else {
            return false;
        };
        if key.state != ButtonState::Pressed || key.repeat || key.synthetic {
            return false;
        }
        let escape = key.logical == LogicalKey::Named(NamedKey::Escape);
        if let Some(Reset::Bill { id, npc, price, .. }) = state.reset
            && ui.focused_target() == Some(id)
            && (escape || key.logical == LogicalKey::Named(NamedKey::Enter))
        {
            ui.hide(id);
            state.reset = None;
            if !escape {
                effects.push(Effect::Send(perform(npc, price)));
            }
            return true;
        }
        escape
            && ui
                .focused_target()
                .is_some_and(|id| ui.window(id).is_some_and(|window| window.name() == NAME) && ui.hide(id))
    }

    pub(crate) fn observe_skill_window(&mut self, message: &ServerMessage) {
        // SKC-035 (Q-2565): a `SkillFailed` for a use that is no longer queued (replaced by a later one, or dropped
        // with the queue) prints nothing; the server answers those `busy` (SKS-039).
        let dropped = match message {
            ServerMessage::SkillFailed { seq: Some(seq), .. } => self
                .world_entities
                .as_mut()
                .is_some_and(|world| world.skills.take_dropped(*seq)),
            _ => false,
        };
        let Some(hud) = &mut self.hud else { return };
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        hud.skill_window.observe(message, own);
        let text = crate::hud::Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let skills = self.content.tables.get("skills");
        if let Some(line) = hud
            .skill_window
            .feedback
            .observe(text, skills, own, hud.items.player.class, message)
            .filter(|_| !dropped)
        {
            hud.information(&mut self.ui.windows, text, line);
        }
        match message {
            ServerMessage::SkillResetResult {
                query, code, price, ..
            } => self.skill_reset_result(*query, *code, *price),
            ServerMessage::ZoneChange { .. } => self.close_skill_reset(),
            _ => {}
        }
    }

    pub(super) fn skill_reset_waiting(&self) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|hud| matches!(hud.skill_window.reset, Some(Reset::Waiting { .. })))
    }

    pub(super) fn skill_reset_sent(&mut self, npc: EntityId, query: bool) {
        self.close_skill_reset();
        if let Some(hud) = &mut self.hud {
            hud.skill_window.reset = Some(Reset::Waiting { npc, query });
        }
    }

    /// Q-2199: a bill shown over the NPC's open menu closes when that menu closes.
    pub(super) fn close_skill_bill_without_menu(&mut self) {
        if let Some(Reset::Bill { npc, menu: true, .. }) =
            self.hud.as_ref().and_then(|hud| hud.skill_window.reset)
            && !self.nqp_menu_open(npc)
        {
            self.close_skill_reset();
        }
    }

    fn close_skill_reset(&mut self) {
        match self.hud.as_mut().and_then(|hud| hud.skill_window.reset.take()) {
            Some(Reset::Bill { id, .. }) => {
                self.ui.windows.hide(id);
            }
            Some(Reset::Confirm { .. }) => {
                self.close_box(CONFIRM);
            }
            _ => {}
        }
    }

    fn skill_reset_result(&mut self, query: bool, code: SkillResetCode, price: u64) {
        let Some(hud) = &mut self.hud else { return };
        let Some(Reset::Waiting { npc, query: expected }) = hud.skill_window.reset else {
            return;
        };
        if query != expected {
            return;
        }
        hud.skill_window.reset = None;
        match (query, code) {
            (true, SkillResetCode::Ok) => self.skill_reset_quote(npc, price),
            (false, SkillResetCode::Ok) => {
                hud.skill_window.reset_hotkeys_pending = true;
                self.skill_information(SkillString::ResetDone, Some(price), false);
            }
            (false, SkillResetCode::PriceChanged) => {
                self.skill_information(SkillString::ResetPriceChanged, Some(price), true);
                self.skill_reset_quote(npc, price);
            }
            (_, code) => {
                let string = match code {
                    SkillResetCode::Money => SkillString::ResetMoney,
                    SkillResetCode::Nothing => SkillString::ResetNothing,
                    SkillResetCode::NotAllowed => SkillString::ResetNotAllowed,
                    SkillResetCode::PriceChanged => SkillString::ResetPriceChanged,
                    SkillResetCode::Ok => return,
                };
                self.skill_information(string, Some(price), true);
            }
        }
    }

    fn skill_reset_quote(&mut self, npc: EntityId, price: u64) {
        let Some(hud) = &self.hud else { return };
        let options = items_ui::Options::from_profile(&self.content.profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let money = self.nqp_reset_money(price);
        let menu = self.nqp_menu_open(npc);
        let confirm = data.text(CONFIRM, &price_arg(price));
        let nation = u32::from(hud.items.player.nation);
        let bill = self
            .content
            .profile
            .front_data()
            .windows
            .contains_key(RESET_BILL)
            .then(|| self.ui.windows.create(RESET_BILL, nation))
            .flatten();
        let quote = if let Some(id) = bill
            && let Some(window) = self
                .ui
                .windows
                .window_mut(id)
                .filter(|window| window.tree.root().is_some())
        {
            let node = bill_control(&window.tree, "string_gold");
            if let Some(node) = node.and_then(|node| window.tree.node_mut(node)) {
                node.text = Some(money);
            }
            if !self.windows.contains(&id) {
                self.windows.push(id);
            }
            // Q-2199: over the NPC's open menu the bill takes the mouse while it has focus, so the menu's controls do
            // not react; its keys are the focused bill's.
            self.ui.windows.set_exclusive_mouse(id, menu);
            // NQP-031 (Q-2199, Q-2281), UIS-023 (Q-2473): over the menu the bill is its child dialog, so the menu
            // stays under it, even a `hides_others` one.
            self.nqp_show_bill(id, npc, true);
            Some(Reset::Bill { id, npc, price, menu })
        } else if let Some(text) = confirm {
            self.post_resolved_box(PostedBox {
                role: CONFIRM.into(),
                text,
                text_id: CONFIRM.into(),
                title_id: None,
                title: None,
                style: MessageStyle::YesNo,
                behaviour: MessageBehaviour::None,
            });
            Some(Reset::Confirm { npc, price })
        } else {
            let _ = self.send_world(perform(npc, price));
            return;
        };
        if let Some(hud) = &mut self.hud {
            hud.skill_window.reset = quote;
        }
    }

    pub(super) fn skill_reset_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if role != CONFIRM {
            return false;
        }
        if let Some(hud) = &mut self.hud
            && let Some(Reset::Confirm { npc, price }) = hud.skill_window.reset.take()
            && answer == BoxAnswer::Yes
        {
            let _ = self.send_world(perform(npc, price));
        }
        true
    }

    fn skill_information(&mut self, string: SkillString, price: Option<u64>, error: bool) {
        let Some(hud) = &self.hud else { return };
        let Some(value) = string.resolve(
            &self.content.profile,
            &self.content.strings,
            &self.options.language,
        ) else {
            return;
        };
        let args = price.map(price_arg);
        crate::hud::arguments::check_kinds(string.id(), args.as_ref().map_or(&[], |args| &args[..]));
        let text = cs_formats::strings::format::Formatter::new(value.language).format(&value.text, |key| {
            args.as_ref()?
                .iter()
                .find_map(|(name, value)| (*name == key).then_some(*value))
        });
        let colour = if error {
            hud.skill_window.settings.colour_error
        } else {
            u32::MAX
        };
        self.hud_line(text, colour);
    }

    pub(super) fn apply_skill_reset_hotkeys(&mut self) {
        if !self.settings.store.character_ready() {
            return;
        }
        let (Some(hud), Some(player)) = (&mut self.hud, &self.player) else {
            return;
        };
        let state = &mut hud.skill_window;
        if !std::mem::take(&mut state.reset_hotkeys_pending) {
            return;
        }
        let policy = state.options.reset_hotkeys;
        if policy == HotkeyPolicy::Keep {
            return;
        }
        let options = items_ui::Options::from_profile(&self.content.profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let context = Context::new(
            &data,
            &hud.items.core.copy,
            player,
            self.world_entities
                .as_ref()
                .and_then(|world| world.store.own_entity()),
            self.content.rules.as_deref(),
            self.input.world.gm_level,
            None,
        );
        hud.items
            .hotkey
            .retain_learned_skills(|skill| state.keep_hotkey(&context, policy, skill));
        self.save_item_hotkeys();
    }

    /// Supplies the completed quests from the local quest journal when its snapshot changes.
    pub fn set_completed_skill_quests(&mut self, quests: impl IntoIterator<Item = u32>) {
        if let Some(hud) = &mut self.hud {
            let quests: std::collections::BTreeSet<u32> = quests.into_iter().collect();
            // SKS-110: the hotbar's shared rules read the same records as `quest_events`.
            hud.items.hotkey.skills.rules.quests.clone_from(&quests);
            if hud.skill_window.quests != quests {
                hud.skill_window.quests = quests;
                hud.skill_window.invalidate(false);
            }
        }
    }

    /// Returns the localized skill tooltip used by the hotkey drag presentation.
    pub fn skill_drag_tooltip(&self, skill: u32) -> Option<(String, u32)> {
        let hud = self.hud.as_ref()?;
        let options = items_ui::Options::from_profile(&self.content.profile);
        let data = super::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        hud.skill_window.drag_tooltip(&data, skill)
    }
}

fn bill_control(tree: &UiTree, name: &str) -> Option<NodeId> {
    use cs_formats::layout::NodeKind;
    tree.node(tree.root()?)?
        .children()
        .iter()
        .rev()
        .copied()
        .find(|&id| {
            tree.node(id).is_some_and(|node| {
                node.control_id.eq_ignore_ascii_case(name)
                    && if name == "string_gold" {
                        matches!(node.kind, NodeKind::Text(_))
                    } else {
                        matches!(node.kind, NodeKind::Button { .. })
                    }
            })
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cs_profile::{MANIFEST_ID, MemorySource, Profile, engine};

    use crate::{
        front::{FrontOptions, roles::FrontContent, stub::StubConfig},
        session::messages::CharState,
    };

    use super::*;

    // SKS-110, SKC-101: the journal's completed quests reach the hotbar's shared rules as well as the window.
    #[test]
    fn skc_101_completed_quests_reach_the_hotbar_rules() -> Result<(), Box<dyn std::error::Error>> {
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name='skill-quests'\nversion='1.0.0'\nprofile_api='3.0'",
        );
        let profile = Profile::load(&source, &engine::profile_schema()?, &engine::engine_tables()?)?;
        let content = FrontContent::empty(profile.clone())?;
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|")?),
        )
        .map_err(|error| error.to_string())?;
        let character = CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        };
        front.hud = Some(Box::new(crate::hud::Hud::new(
            &front.content.profile,
            &character,
            1,
            0,
        )));
        let quests = |front: &FrontRuntime| {
            front
                .hud
                .as_ref()
                .map(|hud| hud.items.hotkey.skills.rules.quests.clone())
        };
        front.set_completed_skill_quests([7, 9]);
        assert_eq!(quests(&front), Some(BTreeSet::from([7, 9])));
        front.set_completed_skill_quests([9]);
        assert_eq!(
            quests(&front),
            Some(BTreeSet::from([9])),
            "a later snapshot replaces the set"
        );
        Ok(())
    }

    type Probed<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

    /// SKS-110 probes: skill `n` is known by the shared `skill_known` when probe `n` holds of the character view.
    const PROBES: &str = "local probes = {
        function(c) local weapon = c.equipment.weapon
            return weapon ~= nil and weapon.id == 70 and weapon.durability == 33 end,
        function(c) return c.quest_events ~= nil and c.quest_events[\"7\"] == \"done\" end,
        function(c) return c.base_stats ~= nil and c.base_stats.free_skill_points == 2 end,
        function(c) return c.states.stealth == true end,
        function(c) return c.position[2] == 5 end,
        function(c) return c.skill_pages[\"1\"] == 4 and c.skill_pages[\"2\"] == nil end,
        function(c) return c.carried_counts[\"70\"] == 2 and c.carried_counts[\"71\"] == nil end,
        function(c) return c.statuses[1] ~= nil and c.statuses[1].status == \"focus\" end,
        function(c) return c.in_party == true end,
        function(c) return c.posture == \"moving\" end,
        function(c, s) return s.id == 11 and s.big == nil and s.wide == nil end,
        function(c) return c.carried_counts[\"72\"] == nil and c.carried_counts[\"73\"] == nil end,
    }
    -- Skills 13-15 are costs, not probes.
    probes[16] = function(c) return c.name == \"Fixture\" end
    probes[17] = function(c) local clan = c.clan
        return type(clan) == \"table\" and clan.id == 5 and clan.duty == 2 and clan.tier == 3
            and clan.grade == 4 and clan.alliance == 6 end
    return { skill_known = function(character, skill) return probes[skill.id](character, skill) end }";

    /// A world runtime whose own player (entity 1) wears item 70 (durability 33) in slot 6 `weapon`, carries one
    /// more 70 and an empty place of 71, holds status `focus`, has 4 points on page 1 and none on page 2, 2 free
    /// points, quest 7 done, is hidden, in a party and running, at (3, 5, 7). Item 72 lies past the bag's 4
    /// places and item 73 in worn place 3, which names no equipment slot: neither place exists (ISV-034).
    /// Skills 1–12 are the probes; skill 11 holds a `big` beyond 2^53 and a `wide` list with an item beyond
    /// i64. Skills 13, 14 and 15 cost one 72, one 73 and two 70. Skills 16 and 17 probe the name `Fixture` and
    /// clan 5 (duty 2, tier 3, grade 4, alliance 6).
    fn probe_world() -> Probed<FrontRuntime> {
        use std::sync::{Arc, Mutex};

        use cs_formats::table::{
            ColumnDef, ColumnType, IntType, NoResolver, RowInput, ScalarType, Schema, Table, TableBuilder,
        };
        use cs_profile::engine::items::ItemProfile;
        use cs_script::{HostOptions, ScriptHost, Side, profile::engine_signatures};
        use cs_world::movement::Mode;

        use crate::{
            front::screens::world::WorldPlayer,
            session::messages::{
                ItemInst, SkillPagePoints, SkillPointsReason, SocialClan, SocialTag, StatusEntry, state_bits,
            },
            world::entities::WorldEntities,
        };

        let definitions = engine::engine_tables()?;
        let builder = |name: &str| -> Probed<TableBuilder> {
            Ok(TableBuilder::new(
                definitions.get(name).ok_or(format!("missing {name} schema"))?,
            ))
        };
        // The engine's skills columns and two of a profile's own (TBL: extra columns are read by name).
        let mut columns = definitions
            .get("skills")
            .ok_or("missing skills schema")?
            .columns()
            .to_vec();
        columns.extend([
            ColumnDef::scalar("big", ScalarType::int(IntType::U64)).nullable(),
            ColumnDef::new("wide", ColumnType::list(ScalarType::int(IntType::U64)))
                .with_default(Vec::<u64>::new()),
        ]);
        let skills_schema = Schema::new(columns)?;
        let mut skills = TableBuilder::new(&skills_schema);
        for id in 1..=17u32 {
            // `required` 99 makes SKS-020's default unknown, so only the rule can make a skill known.
            let mut row = RowInput::new(())
                .with("id", id)
                .with("name", "skills.fixture")
                .with("required", 99u16)
                .with("flags", vec!["usable_dead"]);
            if id == 11 {
                row = row.with("big", 1u64 << 60).with("wide", vec![1u64, u64::MAX]);
            }
            if let Some(item) = [72u32, 73, 70].get((id as usize).wrapping_sub(13)) {
                row = row
                    .with("item", *item)
                    .with("item_count", if *item == 70 { 2u16 } else { 1 });
            }
            assert!(skills.push_row(row));
        }
        let mut statuses = builder("statuses")?;
        assert!(statuses.push_row(RowInput::new(()).with("id", 2u32).with("key", "focus")));
        let mut items = builder("items")?;
        assert!(
            items.push_row(
                RowInput::new(())
                    .with("id", 70u32)
                    .with("name", "items.fixture")
                    .with("category", "weapon")
            )
        );
        let mut slots = builder("equipment_slots")?;
        assert!(
            slots.push_row(
                RowInput::new(())
                    .with("id", 6u32)
                    .with("key", "weapon")
                    .with("role", "right_hand")
            )
        );
        let [skills, statuses, items, slots] =
            [skills, statuses, items, slots].map(|table| table.finish(&NoResolver));
        let (skills, statuses, items, slots) = (skills?, statuses?, items?, slots?);
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='skill-views'\nversion='1.0.0'\nprofile_api='3.0'",
            )
            .with("tables/items.cstbl", items.bytes())
            .with("tables/equipment_slots.cstbl", slots.bytes());
        let item_profile = ItemProfile::load(&source, &engine::profile_schema()?, &definitions)?;
        let profile = item_profile.profile().clone();
        let mut content = FrontContent::empty(profile.clone())?;
        // The profile declares only the engine's columns, so the extended skills table is opened as it is.
        content
            .tables
            .insert("skills".into(), Table::from_bytes(skills.bytes())?);
        for (name, table) in [
            ("statuses", &statuses),
            ("items", &items),
            ("equipment_slots", &slots),
        ] {
            content
                .tables
                .insert(name.into(), profile.tables().open(name, table.bytes())?);
        }
        content.item_profile = Some(item_profile);
        content.rules = Some(Arc::new(Mutex::new(ScriptHost::load(
            &[("probes.luau", PROBES)],
            engine_signatures()?,
            HostOptions::default().with_side(Side::Client),
        )?)));
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|")?),
        )
        .map_err(|error| error.to_string())?;
        let character = CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: Some(SocialTag {
                clan: Some(SocialClan {
                    id: 5,
                    name: "Fixture".into(),
                    duty: 2,
                    tier: 3,
                    grade: 4,
                    alliance: 6,
                    symbol: 0,
                    cloak: 0,
                    cloak_colour: 0,
                    place: None,
                }),
                mark: 0,
                room: None,
            }),
        };
        let position = [3.0, 5.0, 7.0];
        front.player = Some(WorldPlayer {
            zone: 1,
            position,
            heading: 0.0,
            character: Box::new(character.clone().into()),
            time_of_day: 12.0,
            tick: 0,
            tick_rate: 20,
        });
        let mut world = WorldEntities::new(&front.content.profile, 1);
        for message in [
            ServerMessage::EnterWorld {
                zone: 1,
                position,
                heading: 0.0,
                character: Box::new(character.clone()),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            ServerMessage::ZoneEntered { zone: 1 },
            ServerMessage::EntityState {
                id: 1,
                hp_pct: 100,
                state: state_bits::HIDDEN | state_bits::IN_PARTY,
            },
        ] {
            assert!(world.observe(&message, &front.content, 0.0));
        }
        front.world_entities = Some(world);
        let mut hud = crate::hud::Hud::new(&front.content.profile, &character, 1, 0);
        let copy = &mut hud.items.core.copy;
        copy.areas.extend([(0, 16), (1, 4)]);
        for (place, item, count, durability) in [
            ((0, 6), 70, 1, 33),
            ((1, 0), 70, 1, 0),
            ((1, 1), 71, 0, 0),
            ((1, 5), 72, 1, 0),
            ((0, 3), 73, 1, 0),
        ] {
            copy.slots.insert(
                place,
                ItemInst {
                    serial: item.into(),
                    item,
                    count,
                    durability,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        front.hud = Some(Box::new(hud));
        let status = StatusEntry {
            instance: 9,
            status: 2,
            skill: None,
            item: None,
            beneficial: true,
            remaining: None,
            total: None,
            cancellable: false,
            form: None,
            extended: false,
        };
        for message in [
            ServerMessage::SkillPoints {
                reason: SkillPointsReason::Enter,
                free: 2,
                pages: vec![
                    SkillPagePoints { page: 1, points: 4 },
                    SkillPagePoints { page: 2, points: 0 },
                ],
            },
            ServerMessage::StatusUpdate {
                full: true,
                set: vec![status],
                removed: Vec::new(),
            },
        ] {
            front.observe_skills(&message);
            front.observe_items(&message);
            if let Some(hud) = &mut front.hud {
                hud.skill_window.observe(&message, Some(1));
            }
        }
        front.set_completed_skill_quests([7]);
        // The local mover runs: the own entity's displayed movement (`place_own`), read by the hotbar each frame.
        if let Some(world) = &mut front.world_entities {
            world.store.place_own(position.into(), 0.0, Mode::Run, 1.0);
        }
        front.follow_own_for_hotbar_rules();
        Ok(front)
    }

    // SKC-101, SKS-110, WLD-110: the use check's, the skill window's and the hotbar's shared rules see one
    // character view and one skill view, so the same rule gives all three the same answer. Each probe reads one
    // field the paths built apart: `posture` is `moving` while the local mover runs, the skill view leaves out
    // what has no rule value (ARCH-055) as the server's does, `carried_counts` counts existing places only, and
    // `name` and `clan` (the record the server's views give) come from the own entity on every path.
    #[test]
    fn skc_101_use_check_and_skill_window_rules_see_the_same_view() -> Probed {
        let front = probe_world()?;
        let hud = front.hud.as_ref().ok_or("missing HUD")?;
        let player = front.player.as_ref().ok_or("missing player")?;
        let options = items_ui::Options::from_profile(&front.content.profile);
        let data = super::super::item_runtime::data(
            &front.content,
            &front.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let window = Context::new(
            &data,
            &hud.items.core.copy,
            player,
            front.world_entities().and_then(|world| world.own_entity()),
            front.content.rules.as_deref(),
            front.input.world.gm_level,
            None,
        );
        let skills = &front.content.tables["skills"];
        let mut wrong = Vec::new();
        for (probe, field) in [
            "equipment (slot key, instance durability)",
            "quest_events",
            "base_stats",
            "states (hidden mirrors stealth)",
            "position ([x, y, z])",
            "skill_pages (no empty page)",
            "carried_counts (no empty place)",
            "statuses",
            "in_party",
            "posture (moving)",
            "skill view (no value beyond 2^53)",
            "carried_counts (existing places only)",
            "name",
            "clan ({ id, duty, tier, grade, alliance })",
        ]
        .into_iter()
        .enumerate()
        {
            // Skills 13-15 are the costs of the carried-places test; the name and clan probes follow them.
            let skill = probe as u32 + if probe < 12 { 1 } else { 4 };
            let row = skills.get(skill).ok_or("missing skill")?;
            // The use check's rule call with its caster view (SKC-040's `respawn_scroll_allowed` names the rule).
            let check = front.respawn_scroll_allowed(skill, Some("skill_known"));
            let shown = window.known(&hud.skill_window, row);
            let hotbar = hud
                .items
                .hotkey
                .skills
                .rules
                .known(Some(&hud.items.core.copy), &data, row);
            if !(check && shown && hotbar) {
                wrong.push(format!(
                    "{field}: use check {check}, window {shown}, hotbar {hotbar}"
                ));
            }
        }
        // Every probe holds on every path: the same rule sees the same value whichever path calls it.
        assert!(wrong.is_empty(), "{wrong:#?}");
        Ok(())
    }

    // SKC-045, SKC-040 `item`, ISV-034: the use check's light check, the skill window's and the hotbar's count
    // carried items over the same places, the ones that exist. Skill 13 needs item 72, past the bag's places;
    // skill 14 needs item 73, in a worn place naming no equipment slot; skill 15 needs the two 70s carried.
    #[test]
    fn skc_045_use_check_window_and_hotbar_count_the_same_carried_places() -> Probed {
        let front = probe_world()?;
        let hud = front.hud.as_ref().ok_or("missing HUD")?;
        let player = front.player.as_ref().ok_or("missing player")?;
        let options = items_ui::Options::from_profile(&front.content.profile);
        let data = super::super::item_runtime::data(
            &front.content,
            &front.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let copy = &hud.items.core.copy;
        let window = Context::new(
            &data,
            copy,
            player,
            front.world_entities().and_then(|world| world.own_entity()),
            front.content.rules.as_deref(),
            front.input.world.gm_level,
            None,
        );
        let skills = &front.content.tables["skills"];
        let zone = player.zone;
        let lit = |skill: u32| -> Probed<[bool; 3]> {
            let row = skills.get(skill).ok_or("missing skill")?;
            Ok([
                front.skill_light_check(skill),
                window.light(&hud.skill_window, row),
                hud.items
                    .hotkey
                    .skills
                    .light_check(copy, &data, skill, zone, false),
            ])
        };
        assert_eq!(lit(15)?, [true; 3], "two 70s carried: use check, window, hotbar");
        assert_eq!(lit(13)?, [false; 3], "72 lies past the bag's places");
        assert_eq!(lit(14)?, [false; 3], "73 lies in a worn place naming no slot");
        Ok(())
    }
}
