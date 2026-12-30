//! Routes live frame and session events to the item windows.

use cs_profile::engine::{
    front::{MessageBehaviour, MessageStyle},
    items_ui::Options,
};
use cs_ui::{BoxAnswer, UiEvent, UiFrame, input::UiInput, windows::WindowManager};

use super::{
    FrontRuntime, Screen,
    roles::{FrontContent, PostedBox},
};
use crate::{
    hud::{Line, Text},
    items::{
        ConfirmChild, ItemUi,
        core::{Data, Player},
        hotkey,
        inventory::{self, Effect},
        service, trade,
    },
    session::messages::{ClientMessage, ServerMessage},
};

pub(crate) fn data<'a>(
    content: &'a FrontContent,
    language: &'a str,
    player: &'a Player,
    rows: &'a cs_profile::engine::items_ui::Rows,
    options: &'a Options<'a>,
) -> Data<'a> {
    Data {
        profile: &content.profile,
        item_profile: content.item_profile.as_ref(),
        tables: &content.tables,
        catalog: &content.strings,
        language,
        player,
        rows,
        options,
    }
}

impl FrontRuntime {
    #[cfg(feature = "dev")]
    pub(crate) fn setup_replay_hotkeys(
        &mut self,
        page: Option<u8>,
        keys: impl Iterator<Item = (u8, u8, crate::items::hotkey::ReplayKey)>,
        skills: impl Iterator<Item = u32>,
    ) -> cs_engine::assets::Result<Vec<String>> {
        let mut keys = keys.peekable();
        let mut skills = skills.peekable();
        if page.is_none() && keys.peek().is_none() && skills.peek().is_none() {
            return Ok(Vec::new());
        }
        let hud = self
            .hud
            .as_mut()
            .ok_or("hotkey and learned skill setup needs a HUD")?;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let bar = &mut hud.items.hotkey;
        let notes = bar.setup_replay(&hud.items.core.copy, &data, page, keys, skills)?;
        bar.recheck(
            &hud.items.core.copy,
            &data,
            self.player.as_ref().map_or(0, |player| player.zone),
        );
        Ok(notes)
    }

    /// TST-050 (dev, a played sequence's notes): from now on, what becomes of each `hotkey:N` press is traced, from
    /// its key's binding to the bar and the skill checks; [`Self::take_hotkey_trace`] takes the lines.
    #[cfg(feature = "dev")]
    pub(crate) fn trace_hotkey_presses(&mut self) {
        self.input.trace_hotkey_misses();
        if let Some(hud) = &mut self.hud {
            hud.items.hotkey.trace.get_or_insert_with(Default::default);
        }
    }

    /// TST-050 (dev): the traced lines since the last call, each `hotkey:N: what happened`.
    #[cfg(feature = "dev")]
    pub(crate) fn take_hotkey_trace(&mut self) -> Vec<String> {
        let mut lines = self.input.take_hotkey_misses();
        if let Some(trace) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.trace.as_mut()) {
            lines.append(&mut trace.lines);
        }
        lines
    }

    /// TST-050 (dev): the skill checks' outcome of the skill a traced hotkey press handed on.
    #[cfg(feature = "dev")]
    pub(crate) fn note_hotkey_skill(&mut self, note: String) {
        if let Some(trace) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.trace.as_mut()) {
            trace.skill = Some(note);
        }
    }

    /// TST-050 (dev): each `hotkey:N` action of this frame was taken by `by` before the bar saw it.
    #[cfg(feature = "dev")]
    pub(crate) fn trace_hotkey_taken(&mut self, by: &str) {
        if let Some(trace) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.trace.as_mut()) {
            trace.taken(&self.input.frame.actions, by);
        }
    }

    /// TST-050 (dev): each `hotkey:N` action of this frame was kept from the bar by the focused message box, which
    /// takes the keys (UIS-050); the line names the box by its role and text.
    #[cfg(feature = "dev")]
    pub(crate) fn trace_hotkey_taken_by_box(&mut self) {
        let Some(open) = self.ui.messages.focused() else {
            return;
        };
        let request = open.request();
        let by = format!("an open message box: {} {:?}", request.role, request.text);
        self.trace_hotkey_taken(&by);
    }

    /// TST-050 (dev, a played sequence's notes at t = 0): the hotkey bar as the client holds it, then for each of
    /// `skills` (the start's hotkey skills) whether the client's skill table has it, whether its `known` check passes
    /// and what a press would do now.
    #[cfg(feature = "dev")]
    pub(crate) fn hotkey_report(&self, skills: &[u32]) -> Vec<String> {
        let Some(hud) = &self.hud else {
            return vec!["hotkey bar at t = 0: there is no HUD".into()];
        };
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let mut notes = vec![hud.items.hotkey.bar_report(&data)];
        notes.extend(skills.iter().map(|&skill| self.skill_check_report(skill)));
        notes
    }

    #[cfg(feature = "dev")]
    pub(crate) fn replay_inventory_differences(
        &self,
        expected_money: Option<u64>,
        bag: impl Iterator<Item = (u16, u32, u32)>,
    ) -> Vec<String> {
        let mut bag = bag.peekable();
        if expected_money.is_none() && bag.peek().is_none() {
            return Vec::new();
        }
        let Some(hud) = &self.hud else {
            return vec!["could not observe starting money or inventory".into()];
        };
        let copy = &hud.items.core.copy;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let bag_area = copy
            .areas(&data)
            .into_iter()
            .find(|area| area.kind == crate::items::moves::AreaKind::Bag)
            .map(|area| area.id);
        let mut notes = Vec::new();
        if let Some(expected) = expected_money
            && (!copy.money_known || copy.money != expected)
        {
            notes.push(format!(
                "wanted money {expected}, received {:?}",
                copy.money_known.then_some(copy.money)
            ));
        }
        for (slot, item, count) in bag {
            let observed = bag_area
                .and_then(|area| copy.slots.get(&(area, slot)))
                .map(|inst| (inst.item, inst.count));
            if observed != Some((item, count)) {
                notes.push(format!(
                    "wanted bag slot {slot} with item {item} × {count}, received {observed:?}"
                ));
            }
        }
        notes
    }

    pub(crate) fn observe_items(&mut self, message: &ServerMessage) {
        let request_name = match message {
            ServerMessage::ItemResult { seq, .. } | ServerMessage::ServiceResult { seq, .. } => {
                self.hud.as_mut().and_then(|hud| hud.items.core.take_reply(*seq))
            }
            _ => None,
        };
        if self.observe_merchants(message, request_name) {
            return;
        }
        self.observe_trade(message);
        let Some(hud) = &mut self.hud else { return };
        let player = &mut hud.items.player;
        if let ServerMessage::FamiliarRecords {
            full,
            records,
            removed,
        } = message
        {
            crate::m13::familiars::record_updates(&mut player.familiar_records, *full, records, removed);
        }
        let own = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.own_entity());
        if let Some(own) = own {
            player.title = own.standing.map(|standing| standing.title);
        }
        player.checks.host.clone_from(&self.content.rules);
        player.checks.observe_own(own);
        player.checks.zone = self.player.as_ref().map_or(0, |player| player.zone);
        let rules = &mut hud.items.hotkey.skills.rules;
        rules.host = self.content.rules.clone();
        rules.follow(own);
        rules.observe(message);
        player.disarmed = rules.has_status_state(&self.content.tables, "disarmed");
        match message {
            ServerMessage::ClassChanged { id, class } if own.is_some_and(|own| own.id == *id) => {
                player.class = *class;
            }
            ServerMessage::SelfStats {
                hp,
                hp_max,
                mp,
                mp_max,
                stats,
                ..
            } => {
                player.hp = *hp;
                player.checks.hp_max = *hp_max;
                player.checks.mp = *mp;
                player.checks.mp_max = *mp_max;
                player.stats = stats.iter().map(|stat| (stat.id, stat.value)).collect();
            }
            ServerMessage::LevelChange { id, level, .. } if own.is_some_and(|own| own.id == *id) => {
                player.level = *level;
            }
            ServerMessage::EntityLooks { id, form, .. } if own.is_some_and(|own| own.id == *id) => {
                player.form = *form;
            }
            // HUD-170 (Q-2308): `Death` changes no HP; the item rules test `dead` instead.
            ServerMessage::Death { id, .. } if own.is_some_and(|own| own.id == *id) => player.dead = true,
            ServerMessage::EntityState { id, state, .. } if own.is_some_and(|own| own.id == *id) => {
                player.dead = state & crate::session::messages::state_bits::DEAD != 0;
            }
            ServerMessage::Respawn { hp, .. } => {
                player.hp = *hp;
                player.dead = false;
            }
            ServerMessage::RepairOpen { .. } if hud.item_windows.id(inventory::NAME).is_some() => {
                self.input.world.skill_targeting = false;
                self.input.world.ground_aiming = false;
            }
            _ => {}
        }
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let own = own.map(|own| own.id);
        if hud.items.npc_windows.loot.accepts(message) && hud.items.service.accepts(message) {
            hud.items
                .core
                .observe(&mut self.ui.windows, &data, message, request_name);
        }
        let mut effects = hud.items.inventory.observe(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            message,
        );
        if matches!(message, ServerMessage::ZoneChange { .. }) {
            hud.items
                .inventory
                .end_repair(&mut hud.items.core, &mut self.ui.windows, &hud.item_windows);
        }
        // IWN-096 (Q-1912): an item's loot notice line may take the title colour of its loot tooltip.
        let loot_colour = match (message, &self.player) {
            (ServerMessage::LootNotice { item, count, .. }, Some(player)) if *item != 0 => {
                let info = &hud.item_info;
                let carried = &info.tooltip.carried;
                let values = info.status.values(
                    &player.character,
                    &self.content.tables,
                    &self.content.profile,
                    carried.money,
                    carried.weight,
                    carried.capacity,
                );
                info.tooltip.loot_notice_colour(
                    (&info.rows, &info.settings, &self.content.profile),
                    crate::items::tooltip::source::Data {
                        profile: self.content.item_profile.as_ref(),
                        tables: &self.content.tables,
                    },
                    &values,
                    (*item, *count),
                )
            }
            _ => None,
        };
        effects.extend(
            hud.items.npc_windows.observe_npc_items(
                &mut hud.items.core,
                &mut self.ui.windows,
                &hud.item_windows,
                &data,
                message,
                (
                    own,
                    self.player
                        .as_ref()
                        .map(|player| player.character.summary.name.as_str()),
                    loot_colour,
                ),
            ),
        );
        effects.extend(hud.items.service.observe(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            message,
            self.time.now,
        ));
        let zone = self.player.as_ref().map_or(0, |player| player.zone);
        hud.items.hotkey.skills.rules.zone = zone;
        hud.items
            .hotkey
            .observe(&hud.items.core, &data, message, (own, zone));
        self.save_item_hotkeys();
        self.item_effects(effects);
        self.item_notices();
    }

    pub(crate) fn close_trade_npc_windows(&mut self) {
        if let Some(hud) = &mut self.hud {
            let mut effects = hud.items.npc_windows.close_for_trade(
                &mut hud.items.core,
                &mut self.ui.windows,
                &hud.item_windows,
            );
            effects.extend(
                hud.items
                    .service
                    .close(&mut hud.items.core, &mut self.ui.windows, true),
            );
            hud.items
                .inventory
                .end_repair(&mut hud.items.core, &mut self.ui.windows, &hud.item_windows);
            self.item_effects(effects);
        }
    }

    pub(crate) fn close_hidden_npc_items(&mut self) {
        if let Some(hud) = &mut self.hud {
            let effects = hud.items.npc_windows.close_hidden(
                &mut hud.items.core,
                &mut self.ui.windows,
                &hud.item_windows,
            );
            self.item_effects(effects);
        }
    }

    pub(super) fn restore_item_hotkeys(&mut self) {
        if !self.settings.store.character_ready() {
            return;
        }
        use crate::settings::store::Source;
        let applied = |key| {
            self.settings
                .store
                .effective(key)
                .filter(|value| value.source != Source::Schema)
                .map(|value| &value.value)
        };
        let Some(hud) = &mut self.hud else { return };
        if hud.items.hotkey.restored() {
            return;
        }
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        if hud.items.hotkey.restore(
            &hud.items.core.copy,
            &data,
            applied("state.hotkeys"),
            applied("state.hotkeys_layout"),
        ) {
            let zone = self.player.as_ref().map_or(0, |player| player.zone);
            let ui = &mut self.ui.windows;
            hud.items.hotkey.recheck(&hud.items.core.copy, &data, zone);
            hud.items
                .hotkey
                .sync_layout(ui, &hud.item_windows, data.profile, data.rows);
        }
    }

    /// SKS-110: the hotbar's shared rules see the own entity's state bits and movement (WLD-110 `posture`) as
    /// they are this frame: the local mover changes them between server messages.
    pub(crate) fn follow_own_for_hotbar_rules(&mut self) {
        let own = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.own_entity());
        if let Some(hud) = &mut self.hud {
            hud.items.hotkey.skills.rules.follow(own);
        }
    }

    pub(super) fn item_before_input(&mut self, input: &UiInput) {
        if self.screen != Screen::World {
            return;
        }
        self.restore_item_hotkeys();
        self.follow_own_for_hotbar_rules();
        let Some(hud) = &mut self.hud else { return };
        hud.items.core.cursor = input.cursor;
        hud.items.hotkey.tick(self.time.now);
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let request = hud.items.core.expire(&mut self.ui.windows, self.time.now);
        if request.is_some() {
            hud.items.hotkey.expire_moves(&hud.items.core);
        }
        let mut effects = hud.items.inventory.before_input(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
        );
        hud.items.inventory.tick(&hud.items.core, &data, self.time.now);
        effects.extend(hud.items.npc_windows.reconcile_npc_items(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            self.time.now,
        ));
        effects.extend(hud.items.trade.before_input(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
        ));
        hud.items
            .inventory
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
        hud.items.npc_windows.refresh_npc_items(
            &hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
        );
        effects.extend(hud.items.service.reconcile(
            &mut hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
            (self.time.now, &mut hud.random),
        ));
        hud.items
            .service
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
        hud.items
            .hotkey
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
        self.cursor.set_repair(
            hud.items
                .inventory
                .repair_cursor(&hud.items.core, &hud.item_windows, &data),
        );
        if let Some(message) = request {
            self.item_effects(vec![Effect::Send(message)]);
        }
        self.item_effects(effects);
        self.refresh_trade();
    }

    pub(in crate::front) fn helper_service_moved(&mut self) {
        if let Some(hud) = &mut self.hud {
            let effects = hud
                .items
                .service
                .close_on_movement(&mut hud.items.core, &mut self.ui.windows);
            self.item_effects(effects);
        }
    }

    /// A focused message box takes none of this mouse input (UIS-052, Q-1842): the front keeps the buttons from it
    /// only while a box holds the mouse, and keeps the binding actions and the wheel while a box takes the keys.
    pub(super) fn item_after_input(&mut self, frame: &mut UiFrame) {
        if self.screen != Screen::World {
            #[cfg(feature = "dev")]
            self.trace_hotkey_taken("nothing: the screen is not the world");
            return;
        }
        self.familiar_bar_after_input(frame.input.left.release);
        if self.seal_info_input(frame) || self.merchant_input(frame) {
            #[cfg(feature = "dev")]
            self.trace_hotkey_taken("the seal info or merchant window's mouse input");
            if let Some(hud) = &mut self.hud {
                frame.events.extend(
                    hud.items
                        .core
                        .sounds
                        .drain(..)
                        .map(|asset| UiEvent::PlaySound { asset }),
                );
            }
            frame.mouse_used = true;
            self.input.frame.mouse.left = Default::default();
            self.input.frame.mouse.right = Default::default();
            self.input.frame.mouse.drag_delta = [0.0; 2];
            return;
        }
        if self.familiar_input(frame) {
            #[cfg(feature = "dev")]
            self.trace_hotkey_taken("the familiar window's input");
            frame.mouse_used = true;
            self.input.frame.mouse.left = Default::default();
            self.input.frame.mouse.right = Default::default();
            self.input.frame.mouse.drag_delta = [0.0; 2];
            self.item_notices();
            return;
        }
        if self.item_child_answer(frame) {
            #[cfg(feature = "dev")]
            self.trace_hotkey_taken("an item box's answer");
            return;
        }
        let target = self.world_target().and_then(|selection| match selection {
            crate::world::pick::Selection::Entity(id) => Some(id),
            _ => None,
        });
        let Some(hud) = &mut self.hud else { return };
        let options = Options::from_profile(&self.content.profile);

        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let held = hud.items.core.hand.is_some();
        let zone = self.player.as_ref().map_or(0, |player| player.zone);
        let trade_routes = trade::routes_input(&hud.items.core, &self.ui.windows, &hud.item_windows, frame);
        hud.items.npc_windows.page_wheel(
            &mut hud.items.core,
            &self.ui.windows,
            &hud.item_windows,
            frame,
            !trade_routes && data.profile.bool("iwn.page_wheel").unwrap_or(false),
        );
        let hotkey_layout = hud.items.hotkey.layout();
        let (hotkey_mouse, hotkey_uses) = if trade_routes {
            #[cfg(feature = "dev")]
            if let Some(trace) = &mut hud.items.hotkey.trace {
                trace.taken(&self.input.frame.actions, "the trade window's routes");
            }
            (false, Vec::new())
        } else {
            hud.items.hotkey.input(
                &mut hud.items.core,
                &self.ui.windows,
                &hud.item_windows,
                &data,
                hotkey::Input {
                    frame,
                    actions: &self.input.frame.actions,
                    zone,
                    target,
                    now: self.time.now,
                    pointer: hud.items.inventory.draws_hand(),
                    world_double: !frame.mouse_used && self.input.frame.mouse.right.double,
                },
            )
        };
        if trade_routes {
            hud.items.hotkey.skills.cancel_pointer();
        }
        let hotkeys_turned = hud.items.hotkey.layout() != hotkey_layout;
        let other_window = (!trade_routes && !hotkey_mouse)
            .then(|| {
                let service_effects = hud
                    .items
                    .inventory
                    .draws_hand()
                    .then(|| {
                        hud.items.service.input(
                            &mut hud.items.core,
                            &mut self.ui.windows,
                            &hud.item_windows,
                            &data,
                            frame,
                            (self.time.now, self.controls.text_metrics(), &mut hud.random),
                        )
                    })
                    .flatten();
                service_effects.or_else(|| {
                    hud.items.npc_windows.npc_item_input(
                        &mut hud.items.core,
                        &mut self.ui.windows,
                        &hud.item_windows,
                        &data,
                        crate::items::npc::interaction::Input {
                            inventory: &hud.items.inventory,
                            frame,
                            now: self.time.now,
                        },
                    )
                })
            })
            .flatten();
        let window_mouse = other_window.is_some()
            && [frame.input.left, frame.input.right]
                .into_iter()
                .any(|button| button.press || button.release || button.held);
        let effects = if trade_routes {
            hud.items.trade.input(
                &mut hud.items.core,
                &mut self.ui.windows,
                &hud.item_windows,
                &data,
                frame,
            )
        } else if hotkey_mouse {
            Vec::new()
        } else {
            other_window.unwrap_or_else(|| {
                hud.items.inventory.input(
                    &mut hud.items.core,
                    &mut self.ui.windows,
                    &hud.item_windows,
                    &data,
                    inventory::Input {
                        frame,
                        target,
                        merchants: &hud.items.merchants,
                    },
                )
            })
        };
        // A pending inventory confirmation keeps the mouse from the world, the destroy panel's too, whose icon is
        // parked out of the hand (IWN-026).
        if hotkey_mouse
            || window_mouse
            || held
            || hud.items.core.hand.is_some()
            || hud.items.core.count.is_some()
            || !hud.items.inventory.draws_hand()
        {
            frame.mouse_used = true;
            self.input.frame.mouse.left = Default::default();
            self.input.frame.mouse.right = Default::default();
            self.input.frame.mouse.drag_delta = [0.0; 2];
        }
        for usage in hotkey_uses {
            match usage {
                hotkey::Use::Item(effect) => self.item_effects(vec![effect]),
                hotkey::Use::Skill(skill) => {
                    #[cfg(feature = "dev")]
                    if let Some(trace) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.trace.as_mut()) {
                        trace.skill = None;
                    }
                    self.request_cast(skill, target);
                    #[cfg(feature = "dev")]
                    if let Some(trace) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.trace.as_mut()) {
                        let note = trace
                            .skill
                            .take()
                            .unwrap_or_else(|| "no skill checks ran (no world entities)".into());
                        trace.lines.push(format!("skill {skill}: {note}"));
                    }
                }
            }
        }
        self.item_effects(effects);
        self.save_item_hotkeys();
        if hotkeys_turned {
            self.familiar_bar_hotkeys_turned();
        }
        self.item_notices();
        self.refresh_inventory();
        self.refresh_trade();
        if let Some(hud) = &mut self.hud {
            frame.events.extend(
                hud.items
                    .core
                    .sounds
                    .drain(..)
                    .map(|asset| UiEvent::PlaySound { asset }),
            );
        }
    }

    fn seal_info_input(&mut self, frame: &UiFrame) -> bool {
        use crate::items::{
            core::{Gesture, Source, window_at},
            moves::AreaKind,
        };
        use cs_profile::engine::items_ui::ClickAction;
        if !frame.input.right.press && !frame.input.right.release {
            return false;
        }
        let Some(point) = frame.input.cursor else {
            return false;
        };
        let Some(window) = window_at(&self.ui.windows, point, |_| true) else {
            return false;
        };
        let Some(hud) = &mut self.hud else { return false };
        let ui = &self.ui.windows;
        if hud.items.core.locked(window) {
            return false;
        }
        let windows = &hud.item_windows;
        let core = &mut hud.items.core;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let name = ui.window(window).map(|window| window.name()).unwrap_or_default();
        let service = hud.items.service.window() == Some(window);
        let cells = match name {
            inventory::NAME => hud.items.inventory.cells(ui, windows, &data, core),
            trade::NAME => trade::Trade::cells(ui, windows, &data, core),
            "shop" | "storage" => hud.items.npc_windows.npc_cells(core, ui, windows, &data, name),
            _ if service => hud.items.service.inspect_cells(core, ui, windows, &data),
            _ => Vec::new(),
        };
        let cell = inventory::cell_at(ui, &cells, point)
            .or_else(|| hud.items.merchants.stall_item_at(ui, window, point));
        // IWN-024 (specs/2K §13): the profile's `right_click` rows decide. `holds_character` holds for an item
        // listed in `char_seal.sealed_items` with a seal record (IXC-049, IXC-050), and the seal is inspected
        // only when the first matching row is `seal_info`. The rows see the cell's IWN-050 context as `ctx`.
        // Serial 0 never asks (IXC-050), even with a seal record for it: a shop listing has no serial.
        let Some(cell) = cell.filter(|cell| {
            let Some(context_name) = information_context(name, service, cell.role) else {
                return false;
            };
            core.item(cell.source).filter(|item| item.serial != 0).is_some_and(|item| {
                let mut context = data.context(&item, context_name);
                context.worn = matches!(cell.source, Source::Place(at) | Source::TradeBag(at)
                    if core.copy.areas(&data).iter().any(|area| area.id == at.0 && area.kind == AreaKind::Worn));
                context.area = match cell.source { Source::Place(at) | Source::TradeBag(at) => Some(at.0), _ => None };
                context.holds_character = hud.items.merchants.inspectable(data.profile, &item);
                data.rows
                    .right_click
                    .iter()
                    .find(|row| data.matches(&row.when, &context))
                    .is_some_and(|row| row.action == ClickAction::SealInfo)
            })
        }) else {
            return false;
        };
        if let Gesture::Right(_, item) =
            core.gesture(ui, &data, windows.hand_cells(ui), &frame.input, Some(cell), false)
        {
            self.inspect_char_seal(window, item.serial);
        }
        true
    }

    /// IWN-001, IWN-050 (Q-1909): the item window under `point` and the units each of its bag, storage and copy
    /// cells draws, none where it shows no item, read every frame so a cell emptied under a still cursor loses its
    /// tooltip at once and a tooltip's `{count}` is the cell's; for a service window also the items its staged and
    /// result cells show (IWN-050A).
    pub(crate) fn drawn_item_cells(
        &self,
        point: cs_ui::input::CursorPosition,
    ) -> Option<crate::items::tooltip::DrawnWindow> {
        let ui = &self.ui.windows;
        let window = crate::items::core::window_at(ui, point, |_| true)?;
        let hud = self.hud.as_ref()?;
        let windows = &hud.item_windows;
        let core = &hud.items.core;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let name = ui.window(window)?.name();
        let mut service = Vec::new();
        let cells = match name {
            inventory::NAME => {
                let inventory = &hud.items.inventory;
                inventory.drawn_counts(core, &inventory.cells(ui, windows, &data, core))
            }
            trade::NAME => core.drawn_counts(&trade::Trade::cells(ui, windows, &data, core)),
            "shop" | "storage" => {
                core.drawn_counts(&hud.items.npc_windows.npc_cells(core, ui, windows, &data, name))
            }
            _ if hud.items.service.window() == Some(window) => {
                service = hud.items.service.hover_cells(core, ui, windows);
                hud.items.service.drawn_cells(core, ui, windows, &data)
            }
            _ => return None,
        };
        Some(crate::items::tooltip::DrawnWindow {
            window,
            cells,
            service,
        })
    }

    pub(crate) fn inventory_toggle(&mut self, toggle: bool) {
        if self.trade_blocks_window(inventory::NAME) || self.merchant_refuses_window(inventory::NAME) {
            return;
        }
        let Some(hud) = &mut self.hud else { return };
        let options = Options::from_profile(&self.content.profile);
        let ItemUi {
            core,
            inventory,
            player,
            rows,
            ..
        } = &mut hud.items;
        let data = data(&self.content, &self.options.language, player, rows, &options);
        let effects = inventory.toggle(core, &mut self.ui.windows, &hud.item_windows, &data, toggle);
        self.item_effects(effects);
        self.refresh_inventory();
    }

    pub(super) fn item_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if self.merchant_box_answer(role, answer) || self.trade_box_answer(role, answer) {
            return true;
        }
        if role == service::CONFIRM {
            if let Some(hud) = &mut self.hud {
                let options = Options::from_profile(&self.content.profile);
                let data = data(
                    &self.content,
                    &self.options.language,
                    &hud.items.player,
                    &hud.items.rows,
                    &options,
                );
                let effects = hud.items.service.answer(
                    &mut hud.items.core,
                    &self.ui.windows,
                    &hud.item_windows,
                    &data,
                    answer,
                );
                self.item_effects(effects);
                self.item_notices();
                self.refresh_inventory();
            }
            return true;
        }
        if role == crate::items::npc::SELL_CONFIRM {
            if let Some(hud) = &mut self.hud {
                let options = Options::from_profile(&self.content.profile);
                let data = data(
                    &self.content,
                    &self.options.language,
                    &hud.items.player,
                    &hud.items.rows,
                    &options,
                );
                let effects = hud.items.npc_windows.npc.shop.answer(
                    &mut hud.items.core,
                    &mut self.ui.windows,
                    &hud.item_windows,
                    &data,
                    answer,
                );
                self.item_effects(effects);
                self.item_notices();
                self.refresh_inventory();
            }
            return true;
        }
        // IWN-063A (Q-2413): the shop basket's commit question.
        if role == crate::items::npc::COMMIT_BUY || role == crate::items::npc::COMMIT_SELL {
            if let Some(hud) = &mut self.hud {
                let options = Options::from_profile(&self.content.profile);
                let data = data(
                    &self.content,
                    &self.options.language,
                    &hud.items.player,
                    &hud.items.rows,
                    &options,
                );
                let effects = hud.items.npc_windows.npc.shop.commit_answer(
                    &mut hud.items.core,
                    &self.ui.windows,
                    &hud.item_windows,
                    &data,
                    answer,
                );
                self.item_effects(effects);
                self.item_notices();
                self.refresh_inventory();
            }
            return true;
        }
        if role != inventory::DROP_CONFIRM {
            return false;
        }
        if let Some(hud) = &mut self.hud {
            let options = Options::from_profile(&self.content.profile);
            let ItemUi {
                core,
                inventory,
                player,
                rows,
                ..
            } = &mut hud.items;
            let data = data(&self.content, &self.options.language, player, rows, &options);
            let effects = inventory.answer_drop(core, &mut self.ui.windows, &hud.item_windows, &data, answer);
            self.item_effects(effects);
            self.item_notices();
            self.refresh_inventory();
        }
        true
    }

    pub(super) fn refresh_inventory(&mut self) {
        let Some(hud) = &mut self.hud else { return };
        let options = Options::from_profile(&self.content.profile);

        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        hud.items
            .inventory
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
        hud.items.npc_windows.refresh_npc_items(
            &hud.items.core,
            &mut self.ui.windows,
            &hud.item_windows,
            &data,
        );
        hud.items
            .service
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
        hud.items
            .hotkey
            .refresh(&hud.items.core, &mut self.ui.windows, &hud.item_windows, &data);
    }

    pub(super) fn item_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let (message, window) = match &effect {
                Effect::Request { message, window, .. } => (Some(message), Some(*window)),
                Effect::WindowRequest { message, windows, .. } => (Some(message), windows.first().copied()),
                _ => (None, None),
            };
            if let (Some(message @ ClientMessage::ItemUse { target, .. }), Some(window)) = (message, window) {
                match self.prepare_item_use(message, window) {
                    Some(Some(skill)) => {
                        self.request_item_skill(skill, *target, effect);
                        continue;
                    }
                    None => continue,
                    Some(None) => {}
                }
            }
            self.item_effects_checked(vec![effect]);
        }
    }

    pub(crate) fn item_effects_checked(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Request {
                    message,
                    window,
                    seq,
                    preview,
                    sound,
                } => {
                    let is_move = matches!(message, ClientMessage::ItemMove { .. });
                    if self.send_world(message).is_ok()
                        && let Some(hud) = &mut self.hud
                    {
                        if is_move {
                            hud.items.hotkey.track_move(seq);
                        }
                        let timeout = self.content.profile.float("iwn.reply_timeout").unwrap_or(10.0);
                        hud.items.core.lock(
                            &mut self.ui.windows,
                            seq,
                            vec![window],
                            self.time.now + timeout,
                            preview,
                            sound,
                        );
                    }
                }
                Effect::WindowRequest {
                    message,
                    windows,
                    seq,
                    sound,
                } => {
                    let is_move = matches!(message, ClientMessage::ItemMove { .. });
                    let is_use = matches!(message, ClientMessage::ItemUse { .. });
                    let Some(window) = windows.first().copied() else {
                        continue;
                    };
                    if self.send_world(message).is_ok()
                        && let Some(hud) = &mut self.hud
                    {
                        if is_move {
                            hud.items.hotkey.track_move(seq);
                        }
                        if is_use && hud.item_windows.id(hotkey::NAME) == Some(window) {
                            hud.items.hotkey.ready_at = self.time.now
                                + self
                                    .content
                                    .profile
                                    .float("hotkeys.shared_cooldown")
                                    .unwrap_or_default();
                        }
                        let timeout = self.content.profile.float("iwn.reply_timeout").unwrap_or(10.0);
                        hud.items.core.lock(
                            &mut self.ui.windows,
                            seq,
                            windows,
                            self.time.now + timeout,
                            Default::default(),
                            sound,
                        );
                    }
                }
                Effect::OkBox { id, text } => {
                    self.close_box(id);
                    self.post_resolved_box(PostedBox {
                        role: id.into(),
                        text,
                        text_id: id.into(),
                        title_id: None,
                        title: None,
                        style: MessageStyle::Ok,
                        behaviour: MessageBehaviour::None,
                    });
                }
                Effect::Send(message) => {
                    let _ = self.send_world(message);
                }
                Effect::OpenCharSeal => self.open_char_seal(),
                Effect::OpenMall => self.open_mall(None, false),
                Effect::OpenClanSymbol => self.open_symbol_registration(),
                Effect::OpenPartyBoard => {
                    self.party_server_action("board", &[]);
                }
                Effect::YesNo { id, text } => self.post_item_confirmation(id, text),
                Effect::WindowYesNo {
                    id,
                    text,
                    window,
                    nation,
                } => {
                    self.close_box(id);
                    let nation = nation.map_or_else(
                        || {
                            self.player.as_ref().map_or_else(
                                || self.cursor_nation(),
                                |player| u32::from(player.character.summary.nation),
                            )
                        },
                        u32::from,
                    );
                    self.post_placed_box(
                        PostedBox {
                            role: id.into(),
                            text,
                            text_id: id.into(),
                            title_id: None,
                            title: None,
                            style: MessageStyle::YesNo,
                            behaviour: MessageBehaviour::None,
                        },
                        nation,
                        cs_ui::message_box::BoxPlacement::Window(window),
                    );
                }
                Effect::CancelBox { id, text } => self.post_item_box(id, text, MessageStyle::Cancel),
                Effect::EntryBox { id, text, title } => self.post_item_entry_box(id, text, title),
                Effect::DismissBox(id) => {
                    self.close_box(id);
                    if let Some(hud) = &mut self.hud
                        && let Some(child) = hud.items.confirmation.filter(|child| child.role == id)
                    {
                        hud.items.confirmation = None;
                        self.ui.windows.hide(child.window);
                    }
                }
                Effect::Hotkey { at, serial } => {
                    if let Some(hud) = &mut self.hud {
                        let options = Options::from_profile(&self.content.profile);
                        let data = data(
                            &self.content,
                            &self.options.language,
                            &hud.items.player,
                            &hud.items.rows,
                            &options,
                        );
                        let zone = self.player.as_ref().map_or(0, |player| player.zone);
                        hud.items.hotkey.handoff(
                            &mut hud.items.core,
                            &self.ui.windows,
                            &hud.item_windows,
                            &data,
                            (at, serial),
                            zone,
                        );
                    }
                }
            }
        }
    }

    fn post_item_confirmation(&mut self, id: &'static str, text: String) {
        let owner = match id {
            trade::CONFIRM => Some(trade::NAME),
            crate::items::npc::SELL_CONFIRM
            | crate::items::npc::COMMIT_BUY
            | crate::items::npc::COMMIT_SELL => Some(crate::items::npc::SHOP),
            _ => None,
        };
        if let Some(owner) = owner
            && self
                .content
                .profile
                .front_data()
                .windows
                .contains_key("confirm_box")
        {
            if let Some(previous) = self.hud.as_mut().and_then(|hud| hud.items.confirmation.take()) {
                self.ui.windows.hide(previous.window);
                if previous.role != id {
                    self.discard_item_confirmation(previous.role);
                }
            }
            if let Some(child) = self.open_item_child(id, owner, text) {
                if let Some(hud) = &mut self.hud {
                    hud.items.confirmation = Some(child);
                }
            } else {
                self.discard_item_confirmation(id);
            }
            return;
        }
        self.post_item_box(id, text, MessageStyle::YesNo);
        if owner.is_some() && !self.has_yes_no_controls(id) {
            self.close_box(id);
            self.discard_item_confirmation(id);
        }
    }

    fn open_item_child(&mut self, role: &'static str, owner: &str, text: String) -> Option<ConfirmChild> {
        use crate::hud::windows::child_path;
        use cs_formats::layout::NodeKind;

        let owner = self.hud.as_ref()?.item_windows.id(owner)?;
        let window = self.ui.windows.create("confirm_box", self.cursor_nation())?;
        if !self.windows.contains(&window) {
            self.windows.push(window);
        }
        let tree = &mut self.ui.windows.window_mut(window)?.tree;
        let root = tree.root()?;
        let message = child_path(tree, root, "text_msg", |kind| matches!(kind, NodeKind::Text(_)))?;
        let button = |name| child_path(tree, root, name, |kind| matches!(kind, NodeKind::Button { .. }));
        let yes = button("btn_ok")?;
        let no = button("btn_cancel")?;
        if text.is_empty() || !tree.is_visible(message) || !tree.is_visible(yes) || !tree.is_visible(no) {
            return None;
        }
        tree.node_mut(message)?.text = Some(text);
        self.ui.windows.show(window, false);
        // IWN-063 (Q-1412): the shop's own questions sit on it as the count dialog does.
        if [
            crate::items::npc::SELL_CONFIRM,
            crate::items::npc::COMMIT_BUY,
            crate::items::npc::COMMIT_SELL,
        ]
        .contains(&role)
        {
            let above = crate::items::core::count_dialog_above(&self.content.profile);
            crate::items::core::place_count_dialog(&mut self.ui.windows, owner, window, above);
        }
        self.ui.windows.set_exclusive_mouse(window, true);
        Some(ConfirmChild {
            role,
            owner,
            window,
            yes,
            no,
        })
    }

    fn item_child_answer(&mut self, frame: &mut UiFrame) -> bool {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
        let Some(child) = self.hud.as_ref().and_then(|hud| hud.items.confirmation) else {
            return false;
        };
        let showing = |id| {
            self.ui
                .windows
                .window(id)
                .is_some_and(|window| window.accepts_input())
        };
        let clicked = |id| frame.events.contains(&UiEvent::Click { node: id });
        let key = |logical| {
            self.ui.windows.focused() == Some(child.window) && frame.unhandled_keyboard.iter().any(|event| {
            matches!(event, KeyboardEvent::Key(event) if event.state == ButtonState::Pressed && event.logical == LogicalKey::Named(logical))
        })
        };
        let answer = if !showing(child.owner)
            || !showing(child.window)
            || clicked(child.no)
            || key(NamedKey::Escape)
        {
            Some(BoxAnswer::No)
        } else if clicked(child.yes) || key(NamedKey::Enter) {
            Some(BoxAnswer::Yes)
        } else {
            None
        };
        frame.mouse_used = true;
        if let Some(answer) = answer {
            if let Some(hud) = &mut self.hud {
                hud.items.confirmation = None;
            }
            self.ui.windows.hide(child.window);
            self.item_box_answer(child.role, answer);
        }
        true
    }

    fn discard_item_confirmation(&mut self, role: &str) {
        if role == trade::CONFIRM {
            if let Some(hud) = &mut self.hud {
                hud.items.trade.deciding = false;
            }
        } else {
            self.item_box_answer(role, BoxAnswer::No);
        }
    }

    /// UIS-051: an `ok` box with its entry shown, cleared and focused (single line, 32 bytes), for a prompt that needs
    /// text (IWN-021A). A message-box layout without an entry cannot ask, and the box goes again.
    fn post_item_entry_box(&mut self, id: &'static str, text: String, title: Option<String>) {
        self.close_box(id);
        self.post_resolved_box(PostedBox {
            role: id.into(),
            text,
            text_id: id.into(),
            title_id: None,
            title,
            style: MessageStyle::Ok,
            behaviour: MessageBehaviour::None,
        });
        let asks = self
            .ui
            .messages
            .focused_mut()
            .is_some_and(|message| message.request().role == id && message.configure_prompt(32));
        if !asks {
            self.close_box(id);
        }
    }

    /// IWN-021A (Q-2538): the inventory search box's OK marks the items of the bag and of the extra areas whose names
    /// contain its entry's text. Closing the box without OK changes nothing.
    pub(super) fn item_search_answer(&mut self, role: &str, answer: BoxAnswer, text: Option<&str>) -> bool {
        if role != inventory::SEARCH_BOX {
            return false;
        }
        if answer != BoxAnswer::Ok {
            return true;
        }
        let own_name = self
            .player
            .as_ref()
            .map(|player| player.character.summary.name.clone())
            .unwrap_or_default();
        if let Some(hud) = &mut self.hud {
            let options = Options::from_profile(&self.content.profile);
            let ItemUi {
                core,
                inventory,
                player,
                rows,
                ..
            } = &mut hud.items;
            let data = data(&self.content, &self.options.language, player, rows, &options);
            inventory.search(
                core,
                (&self.ui.windows, &hud.item_windows),
                &data,
                &own_name,
                text.unwrap_or_default(),
            );
        }
        true
    }

    pub(crate) fn post_item_box(&mut self, id: &str, text: String, style: MessageStyle) {
        self.post_resolved_box(PostedBox {
            role: id.into(),
            text,
            text_id: id.into(),
            title_id: None,
            title: None,
            style,
            behaviour: MessageBehaviour::None,
        });
    }

    pub(crate) fn item_notices(&mut self) {
        if let Some(hud) = &mut self.hud {
            let text = Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            };
            for (notice, string) in hud.items.core.take_notices() {
                let line = Line {
                    text: notice.text,
                    colour: notice.colour,
                };
                match string {
                    Some(string) => hud.information_from(&mut self.ui.windows, &string, line),
                    None => hud.information(&mut self.ui.windows, text, line),
                }
            }
        }
        // NQP-053, IWN-089A (Q-2577): an outcome a run held raises the helper's event as its text prints.
        let ended = self
            .hud
            .as_mut()
            .map(|hud| hud.items.service.take_ended_runs())
            .unwrap_or_default();
        for (service, outcome) in ended {
            self.raise_item_service_tip(service, outcome);
        }
    }

    /// Active shop, currency, tax rate and published entry for an authored shop cell.
    pub fn item_shop_quote(
        &self,
        page: u8,
        place: u8,
    ) -> Option<(u32, u8, i16, crate::session::messages::ShopEntry)> {
        self.hud
            .as_ref()?
            .items
            .npc_windows
            .npc
            .shop
            .unit_quote(page, place)
    }

    /// Rectangle and equipped item numbers for the inventory character preview.
    pub fn inventory_preview(&self) -> Option<(cs_formats::layout::Rect, Vec<(u8, u32)>)> {
        let hud = self.hud.as_ref()?;
        let rect = hud
            .items
            .inventory
            .preview_rect(&self.ui.windows, &hud.item_windows)?;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let worn = hud
            .items
            .core
            .copy
            .areas(&data)
            .into_iter()
            .find(|area| area.kind == crate::items::moves::AreaKind::Worn)?;
        let equipment = (0_u8..32)
            .filter_map(|slot| {
                let item = hud
                    .items
                    .core
                    .item(crate::items::core::Source::Place((worn.id, u16::from(slot))))?;
                Some((slot, item.item))
            })
            .collect();
        Some((rect, equipment))
    }

    pub(super) fn item_key_hook<'a>(
        hud: &'a mut Option<Box<crate::hud::Hud>>,
        effects: &'a mut Vec<Effect>,
        profile: &'a cs_profile::Profile,
    ) -> impl FnMut(&cs_ui::input::KeyboardEvent, &mut WindowManager) -> bool + 'a {
        move |key, ui| {
            let Some(hud) = hud else { return false };
            Self::familiar_key(hud, ui, key)
                || hud.command_list_key(ui, key)
                || hud
                    .items
                    .trade
                    .key(&mut hud.items.core, ui, &hud.item_windows, key, effects)
                || hud.items.service.key(&mut hud.items.core, ui, key, effects)
                || Self::skill_window_key(&mut hud.skill_window, ui, key, effects)
                || hud.items.hotkey.key(key)
                || hud.items.npc_windows.npc_item_key(
                    &mut hud.items.core,
                    ui,
                    &hud.item_windows,
                    key,
                    effects,
                    profile,
                )
                || hud
                    .items
                    .inventory
                    .key(&mut hud.items.core, ui, &hud.item_windows, key, effects)
        }
    }
}

impl FrontRuntime {
    pub(super) fn save_item_hotkeys(&mut self) {
        if self.settings.store.can_change("state.hotkeys")
            && let Some((rows, layout)) = self.hud.as_mut().and_then(|hud| hud.items.hotkey.save())
        {
            for (key, value) in [("state.hotkeys", rows), ("state.hotkeys_layout", layout)] {
                if let Err(error) = self.settings.store.commit(key, value) {
                    tracing::warn!(%error, "could not save item hotkeys");
                }
            }
        }
    }

    pub(crate) fn prepare_item_use(
        &mut self,
        message: &ClientMessage,
        window: cs_ui::windows::WindowId,
    ) -> Option<Option<u32>> {
        let ClientMessage::ItemUse { at, serial, .. } = message else {
            return Some(None);
        };
        let hud = self.hud.as_mut()?;
        let options = Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let core = &mut hud.items.core;
        let at = crate::items::core::place(*at);
        if core.locked(window)
            || hud.item_windows.id(hotkey::NAME) == Some(window) && self.time.now < hud.items.hotkey.ready_at
        {
            return None;
        }
        let item = core.copy.slots.get(&at).filter(|item| item.serial == *serial)?;
        if let Some(code) = hotkey::can_use(core, &data, at, item) {
            core.fail(&data, code);
            return None;
        }
        Some(hotkey::item_skill(&data, item.item))
    }
}

/// The IWN-050 context of a cell in the window `name` (`service` when it is the open service's window), if
/// IXC-050 asks for a sealed item's information from that context: `inventory`, `trade`, `stall`, `shop_buy`,
/// `shop_sell`, `storage` or `service`. A shop window's own cells are `shop_buy`; its bag cells are `shop_sell`.
/// A stall's own cells are `stall`; its bag copy is `inventory`, as its tooltip is.
fn information_context(
    name: &str,
    service: bool,
    role: cs_profile::engine::items_ui::CellRole,
) -> Option<&'static str> {
    use cs_profile::engine::items_ui::CellRole;
    match name {
        inventory::NAME => Some("inventory"),
        trade::NAME => Some("trade"),
        "storage" => Some("storage"),
        "shop" => Some(if role == CellRole::Shop {
            "shop_buy"
        } else {
            "shop_sell"
        }),
        "stall_buy" => Some(if role == CellRole::Stall {
            "stall"
        } else {
            "inventory"
        }),
        _ if service => Some("service"),
        _ => None,
    }
}
