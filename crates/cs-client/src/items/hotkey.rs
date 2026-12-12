//! Shared slot storage and input for the HUD hotkey window (IWN-090–093, SKC-030–036).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{NodeKind, TextValue},
    table::{RowRef, Value},
};
use cs_profile::{
    ProfileValue,
    engine::{
        items_ui::{CellRole, CountMode, HotkeyLayout, ItemMode, Recheck},
        skills_ui::HotkeyPolicy,
    },
};
use cs_ui::{
    NodeId, UiFrame,
    controls::Controls,
    draw::UiDrawList,
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey},
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use super::{
    Windows,
    core::{self, Copy, Core, Data, Place, Source, pos},
    inventory::Effect,
    moves::{self, AreaKind},
    npc::controls,
};
use crate::{
    session::messages::{ClientMessage, EntityId, ItemCode, ItemInst, ServerMessage, TradePhase},
    skills::hotbar::{self, Drop, Navigation, Skills},
};

pub(crate) const NAME: &str = "hotkeys";
type Slot = (u8, u8, u8);

#[derive(Debug, Clone, Copy)]
enum Reference {
    Item(u32),
    ItemSkill { skill: u32, source: u32 },
    Skill(u32),
}

impl Reference {
    fn source(self) -> Option<u32> {
        match self {
            Self::Item(item) => Some(item),
            Self::ItemSkill { source, .. } => Some(source),
            Self::Skill(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Binding {
    area: NodeId,
    name: Option<NodeId>,
    count: Option<NodeId>,
}

#[derive(Default)]
struct FrameOverlay {
    group: Option<NodeId>,
    backgrounds: Vec<NodeId>,
    texts: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    slot: Slot,
    size: [i32; 2],
    grab: [f32; 2],
}

impl Drag {
    fn new(slot: Slot, source: [i32; 4], first: [i32; 4], point: CursorPosition, keep_offset: bool) -> Self {
        let size = core::rect_size(first);
        let grab = if keep_offset {
            [
                point.x as f32 - source[0] as f32,
                point.y as f32 - source[1] as f32,
            ]
        } else {
            size.map(|side| side as f32 / 2.0)
        };
        Self { slot, size, grab }
    }

    fn rect(self, point: CursorPosition) -> [f32; 4] {
        let x = point.x as f32 - self.grab[0];
        let y = point.y as f32 - self.grab[1];
        [x, y, x + self.size[0] as f32, y + self.size[1] as f32]
    }
}

#[derive(Debug, Default)]
pub struct Hotkey {
    references: BTreeMap<Slot, Reference>,
    reserved: BTreeMap<Slot, String>,
    usable: BTreeMap<Slot, bool>,
    page: u8,
    layout: u8,
    shared_slots: bool,
    pressed: Option<Drag>,
    hovered: Option<Slot>,
    right: Option<Slot>,
    mouse: Option<Slot>,
    mouse_since: f64,
    now: f64,
    tooltips: BTreeMap<NodeId, Option<TextValue>>,
    pub(crate) skills: Skills,
    pub(crate) cooldowns: crate::skills::cooldown::Cooldowns,
    dirty: bool,
    restored: bool,
    clear_skills_on_restore: bool,
    move_requests: BTreeSet<u16>,
    pub(crate) ready_at: f64,
}

pub(crate) enum Use {
    Item(Effect),
    Skill(u32),
}

pub(crate) struct Input<'a> {
    pub frame: &'a UiFrame,
    pub actions: &'a [String],
    pub zone: u16,
    pub target: Option<EntityId>,
    pub now: f64,
    pub pointer: bool,
    pub world_double: bool,
}

impl Hotkey {
    pub(crate) fn new(
        mp: u32,
        profile: &cs_profile::Profile,
        rows: &cs_profile::engine::items_ui::Rows,
    ) -> Self {
        let mut bar = Self {
            layout: start_layout(profile, rows),
            shared_slots: profile.bool("hotkeys.shared_slots").unwrap_or_default(),
            ..Self::default()
        };
        bar.skills.rules.mp = mp;
        bar
    }

    pub(crate) fn restore(
        &mut self,
        copy: &Copy,
        data: &Data<'_>,
        records: Option<&toml::Value>,
        layout: Option<&toml::Value>,
    ) -> bool {
        if self.restored {
            return false;
        }
        self.restored = true;
        self.layout = layout
            .and_then(toml::Value::as_integer)
            .and_then(|layout| u8::try_from(layout).ok())
            .filter(|&layout| layout < layouts(data))
            .unwrap_or_else(|| start_layout(data.profile, data.rows));
        let rows = records.and_then(toml::Value::as_array).into_iter().flatten();
        // Shared saves use layout 0. When enabling sharing on an older save, import the
        // displayed layout if it has records, falling back to the lowest populated layout.
        let legacy_layout = if self.shared_slots {
            rows.clone()
                .filter_map(|row| u8::try_from(row.get("layout")?.as_integer()?).ok())
                .min_by_key(|&layout| (layout != self.layout, layout))
        } else {
            None
        };
        for row in rows {
            let index = |key| u8::try_from(row.get(key)?.as_integer()?).ok();
            let Some(((layout, page), slot)) = index("layout").zip(index("page")).zip(index("slot")) else {
                continue;
            };
            let Some(reference) = row.get("ref").and_then(toml::Value::as_str) else {
                continue;
            };
            let key = if self.shared_slots {
                self.dirty |= layout != 0;
                if Some(layout) != legacy_layout {
                    continue;
                }
                (0, page, slot)
            } else {
                (layout, page, slot)
            };
            self.reserved.remove(&key);
            self.references.remove(&key);
            if let Some(item) = reference
                .strip_prefix("item:")
                .and_then(|number| number.parse().ok())
            {
                if let Some(reference) = reference_for(data, item) {
                    self.references.insert(key, reference);
                }
            } else if let Some(skill) = reference
                .strip_prefix("skill:")
                .and_then(|value| value.parse().ok())
            {
                self.references.insert(key, Reference::Skill(skill));
            } else {
                self.reserved.insert(key, reference.to_owned());
            }
        }
        let policy = if std::mem::take(&mut self.clear_skills_on_restore) {
            HotkeyPolicy::Clear
        } else {
            HotkeyPolicy::Validate
        };
        // `restore` has no inventory copy (its callers in items/runtime.rs pass none).
        self.validate(Some(copy), data, policy);
        true
    }

    #[cfg(feature = "dev")]
    pub(crate) fn setup_replay(
        &mut self,
        copy: &Copy,
        data: &Data<'_>,
        page: Option<u8>,
        keys: impl Iterator<Item = (u8, u8, u32)>,
        skills: impl Iterator<Item = u32>,
    ) -> cs_engine::assets::Result<Vec<String>> {
        self.restore(copy, data, None, None);
        if let Some(page) = page {
            if !(1..=pages(data)).contains(&page) {
                return Err(format!("hotkey_page {page} is outside this profile's bar").into());
            }
            self.page = page - 1;
        }
        let mut differences = Vec::new();
        for skill in skills {
            match skill_row(data, skill) {
                Some(row) if self.skills.rules.known(Some(copy), data, row) => {}
                Some(_) => differences.push(format!(
                    "skill {skill} is not learned with the seeded class, level and skill points"
                )),
                None => differences.push(format!("unmapped skill id {skill}")),
            }
        }
        for (page, slot, skill) in keys {
            if !(1..=pages(data)).contains(&page) || !(1..=slots(data)).contains(&slot) {
                return Err(format!("hotkey page {page}, slot {slot} is outside this profile's bar").into());
            }
            if skill_row(data, skill).is_none() {
                differences.push(format!(
                    "unmapped hotkey skill id {skill} at page {page}, slot {slot}"
                ));
                continue;
            }
            let key = (self.slot_layout(), page - 1, slot - 1);
            self.reserved.remove(&key);
            self.assign(data, key, Some(Reference::Skill(skill)));
        }
        Ok(differences)
    }

    pub(crate) fn restored(&self) -> bool {
        self.restored
    }

    #[cfg(feature = "dev")]
    pub(crate) fn active_skill_slot(&self, skill: u32) -> Option<u8> {
        self.references
            .iter()
            .find_map(|(&(layout, page, slot), reference)| {
                (layout == self.slot_layout()
                    && page == self.page
                    && matches!(reference, Reference::Skill(id) if *id == skill))
                .then(|| slot + 1)
            })
    }

    #[cfg(feature = "dev")]
    pub(crate) fn assignment_state(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> (bool, u8, usize) {
        let visible = windows
            .id(NAME)
            .and_then(|id| ui.window(id))
            .is_some_and(|window| window.accepts_input());
        let empty = self
            .bindings(ui, windows, data)
            .keys()
            .filter(|key| self.empty(key))
            .count();
        (visible, self.page + 1, empty)
    }

    fn empty(&self, key: &Slot) -> bool {
        !self.references.contains_key(key) && !self.reserved.contains_key(key)
    }

    fn slot_layout(&self) -> u8 {
        if self.shared_slots { 0 } else { self.layout }
    }

    pub(crate) fn dragging(&self) -> bool {
        self.pressed.is_some()
    }

    pub(crate) fn retain_learned_skills(&mut self, mut keep: impl FnMut(u32) -> bool) {
        let previous = self.reserved.len();
        self.reserved.retain(|_, reference| {
            reference
                .strip_prefix("skill:")
                .and_then(|value| value.parse().ok())
                .is_none_or(&mut keep)
        });
        self.dirty |= previous != self.reserved.len();
    }

    pub(crate) fn save(&mut self) -> Option<(toml::Value, toml::Value)> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let record = |(layout, page, slot), reference| {
            toml::Value::Table(toml::Table::from_iter([
                ("layout".into(), toml::Value::Integer(i64::from(layout))),
                ("page".into(), toml::Value::Integer(i64::from(page))),
                ("slot".into(), toml::Value::Integer(i64::from(slot))),
                ("ref".into(), toml::Value::String(reference)),
            ]))
        };
        let rows = self
            .references
            .iter()
            .filter_map(|(&key, &reference)| {
                let value = match reference {
                    Reference::Skill(skill) => format!("skill:{skill}"),
                    _ => format!("item:{}", reference.source()?),
                };
                Some(record(key, value))
            })
            .chain(
                self.reserved
                    .iter()
                    .map(|(&key, reference)| record(key, reference.clone())),
            )
            .collect();
        Some((toml::Value::Array(rows), toml::Value::Integer(self.layout.into())))
    }

    pub(crate) fn observe(
        &mut self,
        core: &Core,
        data: &Data<'_>,
        message: &ServerMessage,
        (own, zone): (Option<EntityId>, u16),
    ) {
        if let Some(policy) = self.skills.observe(data, message, own) {
            if !self.restored
                && policy == HotkeyPolicy::Clear
                && matches!(message, ServerMessage::ClassChanged { .. })
            {
                self.clear_skills_on_restore = true;
            }
            self.validate(Some(&core.copy), data, policy);
        }
        let move_reply = match message {
            ServerMessage::ItemResult { seq, .. } => self.move_requests.remove(seq),
            _ => false,
        };
        let recalculate = match message {
            ServerMessage::ZoneChange { .. } => {
                self.pressed = None;
                self.right = None;
                true
            }
            ServerMessage::Inventory { .. }
            | ServerMessage::SelfStats { .. }
            | ServerMessage::EntityLooks { .. }
            | ServerMessage::StatusUpdate { .. }
            | ServerMessage::Death { .. }
            | ServerMessage::Respawn { .. } => true,
            // SKC-045: the own state bits are an input of the light check.
            ServerMessage::EntityState { id, .. } => own == Some(*id),
            ServerMessage::InventoryUpdate { .. } | ServerMessage::ItemResult { .. } => {
                move_reply || data.options.hotkey_recheck == Recheck::EveryChange
            }
            _ => false,
        };
        if recalculate {
            self.recheck(&core.copy, data, zone);
        }
    }

    fn validate(&mut self, copy: Option<&Copy>, data: &Data<'_>, policy: HotkeyPolicy) {
        let count = self.references.len();
        self.references.retain(|_, reference| {
            !matches!(*reference, Reference::Skill(skill) if !self.skills.keep(copy, data, skill, policy))
        });
        if self.references.len() != count {
            self.dirty = true;
            self.mouse = self.mouse.filter(|key| self.references.contains_key(key));
        }
    }

    pub(crate) fn tick(&mut self, now: f64) {
        self.now = now;
    }

    pub(crate) fn track_move(&mut self, seq: u16) {
        self.move_requests.insert(seq);
    }

    pub(crate) fn expire_moves(&mut self, core: &Core) {
        self.move_requests.retain(|&seq| core.pending(seq));
    }

    pub(crate) fn recheck(&mut self, copy: &Copy, data: &Data<'_>, zone: u16) {
        self.usable = self
            .references
            .iter()
            .filter_map(|(&key, &reference)| {
                if matches!(reference, Reference::Skill(_)) {
                    return None;
                }
                let usable = source(copy, data, reference).is_some_and(|(_, item)| {
                    let skill = match reference {
                        Reference::Item(_) => item_skill(data, item.item),
                        Reference::ItemSkill { skill, .. } | Reference::Skill(skill) => Some(skill),
                    };
                    zone_allows(data, item, zone)
                        && skill.is_none_or(|skill| self.skill_usable(copy, data, skill, zone))
                });
                Some((key, usable))
            })
            .collect();
    }

    /// IWN-092: an item slot naming a skill is usable when the skill passes SKC-045's light check, the
    /// one a skill slot draws with, less `item` and `known` as the item use's trigger skips them (SKC-040,
    /// Q-1568): the slot greys only when using it would fail.
    pub(crate) fn skill_usable(&self, copy: &Copy, data: &Data<'_>, skill: u32, zone: u16) -> bool {
        self.skills.light_check(copy, data, skill, zone, true)
    }

    fn place(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        data: &Data<'_>,
        (at, serial): (Place, u64),
        key: Slot,
        zone: u16,
    ) {
        if self.reserved.contains_key(&key)
            || !core.copy.areas(data).iter().any(|area| {
                area.id == at.0
                    && matches!(area.kind, AreaKind::Bag | AreaKind::Extra)
                    && area.has_place(data, at.1)
            })
        {
            return;
        }
        let Some(item) = core.copy.slots.get(&at).filter(|item| item.serial == serial) else {
            return;
        };
        if !data.matches(data.options.hotkey_accept, &data.context(item, NAME))
            || !zone_allows(data, item, zone)
        {
            return;
        }
        let Some(reference) = reference_for(data, item.item) else {
            return;
        };
        self.assign(data, key, Some(reference));
        self.recheck(&core.copy, data, zone);
        if let Some(window) = ui.named_window(NAME) {
            core.sounds.extend(data.item_sound(ui, window, item));
        }
    }

    fn assign(&mut self, data: &Data<'_>, (layout, page, slot): Slot, reference: Option<Reference>) {
        let mirror = !self.shared_slots
            && !matches!(
                reference.or_else(|| self.references.get(&(layout, page, slot)).copied()),
                Some(Reference::Skill(_))
            )
            && data.options.hotkey_item_mode == ItemMode::UseSkill
            && data.profile.bool("hotkeys.mirror_layouts").unwrap_or_default();
        let slot_sets = if self.shared_slots { 1 } else { layouts(data) };
        for candidate in 0..slot_sets {
            let key = (candidate, page, slot);
            if (candidate == layout
                || (mirror && !matches!(self.references.get(&key), Some(Reference::Skill(_)))))
                && !self.reserved.contains_key(&key)
            {
                if let Some(reference) = reference {
                    self.references.insert(key, reference);
                } else {
                    self.references.remove(&key);
                    self.usable.remove(&key);
                    if self.mouse == Some(key) {
                        self.mouse = None;
                    }
                }
            }
        }
        self.dirty = true;
    }

    pub(crate) fn handoff(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        source: (Place, u64),
        zone: u16,
    ) {
        if data.options.hotkey_item_mode == ItemMode::UseSkill
            && !core
                .copy
                .slots
                .get(&source.0)
                .and_then(|item| item_skill(data, item.item))
                .is_some_and(|skill| skill_row(data, skill).is_some())
        {
            return;
        }
        if let Some(key) = self
            .bindings(ui, windows, data)
            .into_keys()
            .find(|key| !self.references.contains_key(key) && !self.reserved.contains_key(key))
        {
            self.place(core, ui, data, source, key, zone);
        }
    }

    pub(crate) fn key(&mut self, key: &KeyboardEvent) -> bool {
        if matches!(key, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed
            && key.logical == LogicalKey::Named(NamedKey::Escape))
        {
            return self.skills.cancel_pointer() | self.pressed.take().is_some();
        }
        false
    }

    pub(crate) fn input(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        input: Input<'_>,
    ) -> (bool, Vec<Use>) {
        let Some(window) = windows.id(NAME) else {
            return (false, Vec::new());
        };
        let blocked = blocked(ui, data);
        if !core::visible(ui, window) {
            self.pressed = None;
            self.right = None;
        }
        let navigation = ui
            .window(window)
            .and_then(|window| hotbar::navigation(&window.tree, data, self.layout, input.frame));
        if self.pressed.is_none() && !self.skills.dragging() && core.hand.is_none() {
            self.page_input(data, input.actions);
            match navigation {
                Some(Navigation::Layout) => {
                    self.layout = (self.layout + 1) % layouts(data);
                    self.dirty = true;
                }
                Some(Navigation::Prev) => self.page = self.page.saturating_sub(1),
                Some(Navigation::Next) => self.next_page(data),
                None => {}
            }
        }
        if navigation.is_some() {
            return (true, Vec::new());
        }
        let bindings = self.bindings(ui, windows, data);
        let tree = &ui.window(window).map(|window| &window.tree);
        let dragging_item = input.frame.input.left.release && core.hand.is_some();
        let hovered = input
            .frame
            .input
            .cursor
            .filter(|&point| {
                input.pointer
                    && core::window_at(ui, point, |name| {
                        !dragging_item
                            || name == NAME
                            || windows
                                .bindings(name)
                                .is_some_and(|bindings| !bindings.cells.is_empty())
                    }) == Some(window)
            })
            .and_then(|point| {
                bindings
                    .iter()
                    .find(|(_, binding)| {
                        tree.is_some_and(|tree| {
                            tree.is_visible(binding.area)
                                && tree
                                    .node(binding.area)
                                    .is_some_and(|node| node.icon_hit_test(point))
                        })
                    })
                    .map(|(key, _)| *key)
            });
        self.hovered = hovered;
        let pointer = input.pointer && core.count.is_none() && !core.locked(window);
        let drop = self
            .skills
            .pointer(ui, &core.copy, data, input.frame, pointer && core.hand.is_none());
        let placement = match drop {
            Drop::Captured => return (true, Vec::new()),
            Drop::AtCursor(skill) => hovered.map(|key| (key, skill)),
            Drop::FirstEmpty(skill) => bindings
                .keys()
                .find(|key| self.empty(key))
                .map(|&key| (key, skill)),
            Drop::None => None,
        };
        if let Some((key, skill)) = placement {
            self.assign(data, key, Some(Reference::Skill(skill)));
        }
        if !matches!(drop, Drop::None) {
            return (true, Vec::new());
        }
        let mut effects = Vec::new();
        if !blocked && !core.locked(window) && core.count.is_none() {
            for action in input.actions {
                if let Some(slot) = action
                    .strip_prefix("hotkey:")
                    .and_then(|slot| slot.parse::<u8>().ok())
                    .and_then(|slot| slot.checked_sub(1))
                    .filter(|&slot| slot < slots(data))
                {
                    effects.extend(self.use_slot(
                        core,
                        data,
                        (self.slot_layout(), self.page, slot),
                        window,
                        &input,
                    ));
                }
            }
            if input.world_double
                && let Some(key) = self.mouse
            {
                effects.extend(self.use_slot(core, data, key, window, &input));
            }
        }
        let left = input.frame.input.left;
        let right = input.frame.input.right;
        let pointer_over = hovered.is_some();
        if !input.pointer || core.count.is_some() {
            self.pressed = None;
            self.right = None;
            return (false, effects);
        }
        if left.release && pointer_over && core.hand.is_some() {
            if let Some(hand) = core.hand.take()
                && let (Some(key), Source::Place(at)) = (hovered, hand.cell.source)
                && !core.locked(window)
                && hand.cell.role == CellRole::Inv
            {
                self.place(core, ui, data, (at, hand.item.serial), key, input.zone);
            }
            return (true, effects);
        }
        if right.press {
            self.right = hovered.filter(|key| self.references.contains_key(key));
        }
        if right.release
            && let Some(key) = self.right.take()
        {
            if hovered == Some(key) && !right.double {
                self.mouse = Some(key);
                self.mouse_since = input.now;
            }
            return (true, effects);
        }
        if left.press && core.hand.is_none() && !core.locked(window) {
            self.pressed = hovered
                .filter(|key| self.references.contains_key(key))
                .and_then(|key| {
                    let tree = (*tree)?;
                    let source = tree.node(bindings.get(&key)?.area)?.rect;
                    let first = bindings
                        .values()
                        .next()
                        .and_then(|binding| tree.node(binding.area));
                    let keep_offset = data.profile.bool("hotkeys.drag_keep_offset").unwrap_or(false);
                    Some(Drag::new(
                        key,
                        source,
                        first.map_or(source, |node| node.rect),
                        input.frame.input.cursor?,
                        keep_offset,
                    ))
                });
        }
        if left.release
            && let Some(Drag { slot: from, .. }) = self.pressed.take()
        {
            match hovered {
                Some(to)
                    if to == from
                        && !blocked
                        && (!left.double
                            || matches!(self.references.get(&from), Some(Reference::Skill(_)))) =>
                {
                    effects.extend(self.use_slot(core, data, from, window, &input));
                }
                Some(to) if to != from && !self.reserved.contains_key(&to) => {
                    let reference = self.references.get(&from).copied();
                    self.assign(data, from, None);
                    self.assign(data, to, reference);
                    self.recheck(&core.copy, data, input.zone);
                }
                None => self.assign(data, from, None),
                Some(_) => {}
            }
            return (true, effects);
        }
        (
            pointer_over
                && (left.press || left.held || left.release || right.press || right.held || right.release),
            effects,
        )
    }

    fn page_input(&mut self, data: &Data<'_>, actions: &[String]) {
        let pages = pages(data);
        for action in actions {
            match action.as_str() {
                "hotkey_page_prev" => self.page = self.page.saturating_sub(1),
                "hotkey_page_next" => self.next_page(data),
                action => {
                    if let Some(page) = action
                        .strip_prefix("hotkey_page:")
                        .and_then(|page| page.parse::<u8>().ok())
                        .and_then(|page| page.checked_sub(1))
                        .filter(|&page| page < pages)
                    {
                        self.page = page;
                    }
                }
            }
        }
    }

    fn next_page(&mut self, data: &Data<'_>) {
        self.page = self.page.saturating_add(1).min(pages(data) - 1);
    }

    fn use_slot(
        &self,
        core: &mut Core,
        data: &Data<'_>,
        key: Slot,
        window: WindowId,
        input: &Input<'_>,
    ) -> Option<Use> {
        let reference = *self.references.get(&key)?;
        if let Reference::Skill(skill) = reference {
            return Some(Use::Skill(skill));
        }
        if input.now < self.ready_at {
            return None;
        }
        let (at, item) = source(&core.copy, data, reference)?;
        let serial = item.serial;
        if let Some(code) = can_use(core, data, at, item) {
            core.fail(data, code);
            return None;
        }
        let skill = match reference {
            Reference::Item(_) => item_skill(data, item.item),
            Reference::ItemSkill { skill, .. } | Reference::Skill(skill) => Some(skill),
        };
        if !zone_allows(data, item, input.zone)
            || skill.is_none() && !self.usable.get(&key).copied().unwrap_or(false)
        {
            return None;
        }
        Some(Use::Item(controls::request(core, window, None, None, |seq| {
            ClientMessage::ItemUse {
                seq,
                at: pos(at),
                serial,
                target: input.target,
                point: None,
                status: None,
            }
        })))
    }
}

pub(crate) fn weapon_matches(copy: &Copy, data: &Data<'_>, row: RowRef<'_>) -> bool {
    let kinds = match row.get("weapon") {
        Some(Value::List(kinds)) => kinds,
        _ => Vec::new(),
    };
    let any = row.get("weapon_any") == Some(Value::Bool(true));
    if kinds.is_empty() && !any {
        return true;
    }
    let Some(worn) = copy
        .areas(data)
        .into_iter()
        .find(|area| area.kind == AreaKind::Worn)
    else {
        return false;
    };
    let Some(slots) = data.tables.get("equipment_slots") else {
        return false;
    };
    let in_hand = |hand| {
        slots.rows().find_map(|slot| {
            let role = column_name(slot.get("role"))?;
            let cs_formats::table::KeyRef::U32(index) = slot.key() else {
                return None;
            };
            (role == hand)
                .then(|| copy.slots.get(&(worn.id, u16::try_from(index).ok()?)))
                .flatten()
        })
    };
    let right = in_hand("right_hand");
    let left = in_hand("left_hand");
    if any && right.is_none() && left.is_none() {
        return false;
    }
    let hands = match column_name(row.get("weapon_hand")) {
        Some("right") => [right, None],
        Some("left") => [left, None],
        Some("left_first") => [left.or(right), None],
        _ => [right, left],
    };
    kinds.is_empty()
        || hands.into_iter().flatten().any(|item| {
            data.item(item.item)
                .and_then(|view| view.get("kind"))
                .and_then(|kind| kind.as_u32())
                .is_some_and(|kind| {
                    kinds
                        .iter()
                        .any(|value| integer(Some(value.clone())) == Some(kind))
                })
        })
}

pub(crate) fn column_name(value: Option<Value<'_>>) -> Option<&str> {
    match value? {
        Value::Str(name) | Value::Enum { name, .. } => Some(name),
        _ => None,
    }
}

/// The carried non-worn places, in ISV-034's order (the bag areas, then the extra areas): what an item slot
/// counts and uses (IWN-091 `total` and `first`, IWN-093) and where a resurrection item is looked for (HUD-171).
/// It is the shared walk of the carried places (`skills::window::rules::carried_places`) without the worn area,
/// so a place exists here exactly when it exists for every other client count.
pub(crate) fn carried<'a>(copy: &'a Copy, data: &Data<'_>) -> impl Iterator<Item = (Place, &'a ItemInst)> {
    crate::skills::window::rules::carried_places(data, copy)
        .filter(|&(kind, ..)| kind != AreaKind::Worn)
        .map(|(_, at, item)| (at, item))
}

fn source<'a>(copy: &'a Copy, data: &Data<'_>, reference: Reference) -> Option<(Place, &'a ItemInst)> {
    // TODO(M9, SKC-050): cast item-granted skills through the skill runtime. ItemUse is the
    // current client protocol's entry point, so retain a source item naming the same skill.
    carried(copy, data).find(|(_, item)| match reference {
        Reference::Item(id) => item.item == id,
        Reference::ItemSkill { skill, .. } => item_skill(data, item.item) == Some(skill),
        Reference::Skill(_) => false,
    })
}

fn zone_allows(data: &Data<'_>, item: &ItemInst, zone: u16) -> bool {
    let ctx = data.context(item, NAME);
    data.rows
        .hotkey_zone_rules
        .iter()
        .all(|rule| !data.matches(&rule.when, &ctx) || rule.zones.contains(&zone))
}

fn reference_for(data: &Data<'_>, item: u32) -> Option<Reference> {
    Some(match data.options.hotkey_item_mode {
        ItemMode::Item => Reference::Item(item),
        ItemMode::UseSkill => Reference::ItemSkill {
            skill: item_skill(data, item)?,
            source: item,
        },
    })
}

pub(crate) fn item_skill(data: &Data<'_>, item: u32) -> Option<u32> {
    data.item(item)?.get("use_skill")?.as_u32()
}

pub(crate) fn skill_row<'a>(data: &'a Data<'_>, skill: u32) -> Option<RowRef<'a>> {
    data.tables.get("skills")?.get(skill)
}

pub(crate) fn integer(value: Option<Value<'_>>) -> Option<u32> {
    match value? {
        Value::UInt(value) => u32::try_from(value).ok(),
        Value::Int(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

pub(crate) fn can_use(core: &Core, data: &Data<'_>, at: Place, item: &ItemInst) -> Option<ItemCode> {
    use cs_world::items::ItemValue;
    let context = data.context(item, NAME);
    if core.copy.trade_phase == Some(TradePhase::Open) {
        Some(ItemCode::Trading)
    } else if context.flagged("no_use")
        || !core
            .copy
            .areas(data)
            .iter()
            .any(|area| area.id == at.0 && area.use_items && area.has_place(data, at.1))
    {
        Some(ItemCode::NotAllowed)
    } else if data.player.hp == 0
        && !context
            .view
            .is_some_and(|view| view.get("use_dead") == Some(ItemValue::Bool(true)))
    {
        Some(ItemCode::Dead)
    } else if !moves::meets_character_requirements(data, item) {
        Some(ItemCode::Requirements)
    } else {
        None
    }
}

fn layouts(data: &Data<'_>) -> u8 {
    layout_count(data.profile, data.rows)
}

fn layout_count(profile: &cs_profile::Profile, rows: &cs_profile::engine::items_ui::Rows) -> u8 {
    let count = profile.int("hotkeys.layouts").unwrap_or(2).clamp(1, 4) as u8;
    let authored = rows.hotkey_layouts.len() as u8;
    if authored == 0 { count } else { authored.min(count) }
}

fn start_layout(profile: &cs_profile::Profile, rows: &cs_profile::engine::items_ui::Rows) -> u8 {
    let start = cs_profile::engine::skills_ui::Settings::from_profile(profile).start_layout;
    if start < layout_count(profile, rows) {
        start
    } else {
        0
    }
}

fn pages(data: &Data<'_>) -> u8 {
    data.profile.int("hotkeys.pages").unwrap_or(8).clamp(1, 16) as u8
}

fn slots(data: &Data<'_>) -> u8 {
    data.profile.int("hotkeys.slots").unwrap_or(8).clamp(1, 12) as u8
}

fn blocked(ui: &WindowManager, data: &Data<'_>) -> bool {
    matches!(data.profile.get("hotkeys.blocking_windows"), Some(ProfileValue::List(windows)) if
        windows.iter().any(|name| matches!(name, ProfileValue::Str(name) if
            ui.named_window(name).is_some_and(|id| core::visible(ui, id)))))
}

impl Hotkey {
    fn bindings(&self, ui: &WindowManager, windows: &Windows, data: &Data<'_>) -> BTreeMap<Slot, Binding> {
        let Some(window) = windows.id(NAME).and_then(|id| ui.window(id)) else {
            return BTreeMap::new();
        };
        let tree = &window.tree;
        let mut result = BTreeMap::new();
        if let Some(HotkeyLayout {
            slots: authored,
            names,
            counts,
            group,
            ..
        }) = data.rows.hotkey_layouts.get(usize::from(self.layout))
        {
            let roles = hotbar::bindings(data.profile);
            let parent = group.as_ref().and_then(|name| hotbar::group(tree, &roles, name));
            if group.is_some() && parent.is_none() {
                return result;
            }
            let lookup =
                |name: &str, kind: fn(&NodeKind) -> bool| hotbar::lookup(tree, &roles, parent, name, kind);
            for (index, area) in authored.iter().take(usize::from(slots(data))).enumerate() {
                if let Some(area) = lookup(area, |kind| matches!(kind, NodeKind::Area { .. })) {
                    let text = |names: &[String]| {
                        lookup(names.get(index)?, |kind| matches!(kind, NodeKind::Text(_)))
                    };
                    result.insert(
                        (self.slot_layout(), self.page, index as u8),
                        Binding {
                            area,
                            name: text(names),
                            count: text(counts),
                        },
                    );
                }
            }
        }
        result
    }

    fn count(&self, copy: &Copy, data: &Data<'_>, reference: Reference) -> Option<u64> {
        let id = match reference {
            Reference::Skill(skill) => {
                let id = integer(skill_row(data, skill)?.get("item"))?;
                return Some(hotbar::carried_count(copy, data, id));
            }
            Reference::Item(id) => id,
            Reference::ItemSkill { skill, .. } => integer(skill_row(data, skill)?.get("item"))?,
        };
        let mut held = carried(copy, data)
            .filter(|(_, item)| item.item == id)
            .map(|(_, item)| item);
        let item = held.next()?;
        let first = u64::from(item.count);
        let total = if data.options.hotkey_count_mode == CountMode::Total {
            first + held.map(|item| u64::from(item.count)).sum::<u64>()
        } else {
            first
        };
        data.count_total(item, NAME, CellRole::Hotkey, total)
    }

    pub(crate) fn sync_layout(
        &self,
        ui: &mut WindowManager,
        windows: &Windows,
        profile: &cs_profile::Profile,
        rows: &cs_profile::engine::items_ui::Rows,
    ) {
        let Some(id) = windows.id(NAME) else { return };
        let roles = hotbar::bindings(profile);
        let mut active_group = None;
        if let Some(window) = ui.window_mut(id) {
            for (index, row) in rows.hotkey_layouts.iter().enumerate() {
                let group = row
                    .group
                    .as_deref()
                    .and_then(|name| hotbar::group(&window.tree, &roles, name));
                if let Some(group) = group {
                    window.tree.set_hidden(group, index != usize::from(self.layout));
                    if let Some(node) = window.tree.node_mut(group) {
                        node.pointer_children = true;
                    }
                }
                if index == usize::from(self.layout) {
                    active_group = group;
                    if (row.group.is_none() || group.is_some())
                        && let Some(page) = hotbar::lookup(&window.tree, &roles, group, &row.page, |kind| {
                            matches!(kind, NodeKind::Text(_))
                        })
                        && let Some(node) = window.tree.node_mut(page)
                    {
                        node.text = Some((self.page + 1).to_string());
                    }
                }
            }
        }
        if let Some(group) = active_group {
            ui.anchor_displayed_group(id, group);
        }
    }

    pub(crate) fn refresh(
        &mut self,
        core: &Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) {
        self.sync_layout(ui, windows, data.profile, data.rows);
        let count_effect = cs_profile::engine::skills_ui::Options::from_profile(data.profile).count_effect;
        let Some(id) = windows.id(NAME) else { return };
        let bindings = self.bindings(ui, windows, data);
        let Some(window) = ui.window_mut(id) else { return };
        for (key, binding) in bindings {
            if self.reserved.contains_key(&key) {
                continue;
            }
            let reference = self.references.get(&key).copied();
            let skill = match reference {
                Some(Reference::Skill(id)) => skill_row(data, id),
                _ => None,
            };
            let count = reference
                .filter(|_| self.pressed.map(|drag| drag.slot) != Some(key))
                .and_then(|reference| self.count(&core.copy, data, reference));
            if let Some(node) = binding.count.and_then(|id| window.tree.node_mut(id)) {
                node.text = Some(count.map_or_else(String::new, |count| count.to_string()));
                crate::hud::set_text_effect(node, count_effect);
            }
            let name = reference.and_then(|reference| match reference {
                Reference::Skill(_) => skill.and_then(|row| hotbar::localized(data, row, "name")),
                Reference::ItemSkill { skill, source } => skill_row(data, skill)
                    .and_then(|row| hotbar::localized(data, row, "name"))
                    .or_else(|| Some(controls::item_name(data, source))),
                Reference::Item(item) => Some(controls::item_name(data, item)),
            });
            if let Some(node) = binding.name.and_then(|id| window.tree.node_mut(id)) {
                node.text = Some(
                    name.clone()
                        .filter(|_| self.hovered == Some(key))
                        .unwrap_or_default(),
                );
            }
            if let Some(node) = window.tree.node_mut(binding.area) {
                if reference.is_some() && binding.name.is_none() {
                    self.tooltips
                        .entry(binding.area)
                        .or_insert_with(|| node.tooltip.clone());
                    node.tooltip = name.map(TextValue::Literal);
                } else if let Some(tooltip) = self.tooltips.remove(&binding.area) {
                    node.tooltip = tooltip;
                }
            }
        }
    }

    pub(crate) fn draw(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        controls: &mut Controls,
        list: &mut UiDrawList,
    ) -> Result<(), cs_ui::text::TextError> {
        let Some(tree) = windows
            .id(NAME)
            .and_then(|id| ui.window(id))
            .map(|window| &window.tree)
        else {
            return Ok(());
        };
        let Some(root) = tree.root() else { return Ok(()) };
        let bindings = self.bindings(ui, windows, data);
        let style = crate::skills::cooldown::Style::new(data.profile, self.now);
        let occupied: Vec<_> = bindings
            .into_iter()
            .filter_map(|(key, binding)| Some((key, binding, *self.references.get(&key)?)))
            .collect();
        let overlay = data
            .profile
            .bool("hotkeys.window.frame_over_slots")
            .unwrap_or_default()
            .then(|| self.frame_overlay(tree, data));
        let mut skipped = overlay.as_ref().map_or_else(
            || {
                occupied
                    .iter()
                    .filter_map(|(_, binding, _)| binding.count)
                    .collect()
            },
            |overlay| overlay.texts.clone(),
        );
        controls.draw_control_tree(tree, root, &skipped, list)?;
        let mut cooldown_slots = Vec::new();
        let mut mouse_rect = None;
        for (key, binding, reference) in occupied {
            if self.pressed.map(|drag| drag.slot) != Some(key)
                && tree.is_visible(binding.area)
                && let Some(node) = tree.node(binding.area)
            {
                let rect = node.rect.map(|n| n as f32);
                self.draw_reference(core, data, list, (key, reference), rect);
                let skill = match reference {
                    Reference::Item(item) => item_skill(data, item),
                    Reference::ItemSkill { skill, .. } | Reference::Skill(skill) => Some(skill),
                };
                if let Some(row) = skill.and_then(|skill| skill_row(data, skill)) {
                    cooldown_slots.push((row, rect));
                }
                if self.mouse == Some(key) {
                    mouse_rect = Some(rect);
                }
            }
            if overlay.is_none()
                && let Some(count) = binding.count.filter(|&node| tree.is_visible(node))
            {
                controls.draw_control_tree(tree, count, &[], list)?;
            }
        }
        for (row, rect) in cooldown_slots {
            self.cooldowns.draw(&style, row, rect, list);
        }
        if let Some(overlay) = &overlay
            && let Some(group) = overlay.group
        {
            skipped.extend_from_slice(&overlay.backgrounds);
            controls.draw_control_tree(tree, group, &skipped, list)?;
        }
        if let Some(rect) = mouse_rect {
            hotbar::draw_mouse(data, list, rect, self.now - self.mouse_since);
        }
        if let Some(overlay) = overlay {
            for text in overlay.texts.into_iter().filter(|&node| tree.is_visible(node)) {
                controls.draw_control_tree(tree, text, &[], list)?;
            }
        }
        Ok(())
    }

    fn frame_overlay(&self, tree: &UiTree, data: &Data<'_>) -> FrameOverlay {
        let Some(row) = data.rows.hotkey_layouts.get(usize::from(self.layout)) else {
            return FrameOverlay::default();
        };
        let roles = hotbar::bindings(data.profile);
        let group = row
            .group
            .as_deref()
            .and_then(|name| hotbar::group(tree, &roles, name));
        if row.group.is_some() && group.is_none() {
            return FrameOverlay::default();
        }
        let lookup =
            |name: &str, kind: fn(&NodeKind) -> bool| hotbar::lookup(tree, &roles, group, name, kind);
        let limit = usize::from(slots(data));
        FrameOverlay {
            group,
            backgrounds: row
                .icons
                .iter()
                .take(limit)
                .filter_map(|name| lookup(name, |kind| matches!(kind, NodeKind::Image { .. })))
                .collect(),
            texts: row
                .counts
                .iter()
                .take(limit)
                .chain(row.names.iter().take(limit))
                .filter_map(|name| lookup(name, |kind| matches!(kind, NodeKind::Text(_))))
                .collect(),
        }
    }

    fn draw_reference(
        &self,
        core: &Core,
        data: &Data<'_>,
        list: &mut UiDrawList,
        (key, reference): (Slot, Reference),
        rect: [f32; 4],
    ) {
        if let Reference::Skill(skill) = reference {
            if let Some(icon) = skill_row(data, skill).and_then(hotbar::icon) {
                let enabled = self.pressed.map(|drag| drag.slot) == Some(key)
                    || self
                        .skills
                        .light_check(&core.copy, data, skill, self.skills.rules.zone, false);
                let colour = if enabled {
                    u32::MAX
                } else {
                    cs_profile::engine::skills_ui::Settings::from_profile(data.profile).disabled_colour
                };
                hotbar::draw_skill_icon(data.profile, list, icon, rect, colour);
            }
        } else if let Some(number) = reference.source() {
            let placeholder = ItemInst {
                serial: 0,
                item: number,
                count: 0,
                durability: 0,
                state: 0,
                expires: None,
                props: Vec::new(),
            };
            let item = source(&core.copy, data, reference).map_or(&placeholder, |(_, item)| item);
            let disabled = self.pressed.map(|drag| drag.slot) != Some(key)
                && !self.usable.get(&key).copied().unwrap_or(false);
            data.draw_cell_icon(list, item, NAME, Some(CellRole::Hotkey), rect, disabled);
        }
    }

    pub(crate) fn draw_hand(&self, core: &Core, data: &Data<'_>, list: &mut UiDrawList) {
        if let Some(drag) = self.pressed
            && let Some(&reference) = self.references.get(&drag.slot)
            && let Some(cursor) = core.cursor
        {
            self.draw_reference(core, data, list, (drag.slot, reference), drag.rect(cursor));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cs_formats::{
        font::roles,
        layout::{self, registry},
        strings::{self, Catalog},
        table::{NoResolver, RowInput, Table, TableBuilder},
        texture,
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{engine_tables, items_ui, profile_schema},
    };
    use cs_ui::{draw::UiTexture, text::TextEngine};

    use super::*;
    use crate::session::messages::{CooldownEntry, CooldownKey};

    #[test]
    fn hotkey_draw_orders_cooldown_frame_mouse_and_text() -> Result<(), Box<dyn std::error::Error>> {
        const LAYOUT: &str = r#"
format=1
design_size=[100,100]
[root]
kind='window'
rect=[0,0,100,100]
[[root.children]]
id='active'
kind='window'
rect=[0,0,100,100]
[[root.children.children]]
id='background'
kind='image'
texture='icons/background.ktx2'
rect=[0,0,30,30]
[[root.children.children]]
id='frame'
kind='image'
texture='icons/frame.ktx2'
rect=[0,0,35,35]
[[root.children.children]]
id='slot'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children.children]]
id='count'
kind='text'
font={role='ui',size=12}
colour=0xff112233
rect=[0,0,30,30]
[[root.children.children]]
id='name'
kind='text'
font={role='ui',size=12}
colour=0xff445566
rect=[0,35,60,65]
"#;
        let layout = layout::read(LAYOUT.as_bytes())?;
        let layout = layout::read(layout::write(&layout)?.as_bytes())?;
        let registry = registry::read(b"[hotkeys]\nlayout='ui/test.cslayout'")?;
        let definitions = engine_tables()?;
        let schema = profile_schema()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        skills.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("name", "skills.fixture")
                .with("icon", "icons/skill.ktx2"),
        );
        let tables = BTreeMap::from([(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
        )]);
        let string_id = strings::asset_path("en", "skills")?;
        let skill_strings = strings::write(&strings::parse_source(
            "en",
            "skills",
            b"'skills.class.offer'='Change class?'\n'skills.fixture'='Test'",
        )?)?;
        let mut catalog = Catalog::new("en")?;
        catalog.insert(&string_id, skill_strings.clone())?;
        let mouse_texture = texture::write(&texture::WriteTexture {
            info: texture::TextureInfo {
                width: 1,
                height: 1,
                shape: texture::TextureShape::D2,
                payload: texture::Payload::Native(texture::PixelFormat::Rgba8),
                color_space: texture::ColorSpace::Srgb,
                color_primaries: 1,
                premultiplied_alpha: false,
                metadata: Default::default(),
            },
            supercompression: texture::Supercompression::None,
            levels: &[&[255; 4]],
            global_data: &[],
        })?;
        let player = core::Player::default();
        let core = Core::default();
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'")?;

        for enabled in [false, true] {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='hotkey-test'\nversion='1.0.0'\nprofile_api='1.24'\n[parts]\nvalues=['skills']",
                )
                .with(
                    "profile/skills.toml",
                    format!(
                        "[hotkeys]\nmouse_frames=['icons/mouse.ktx2']\n[hotkeys.window]\nframe_over_slots={enabled}\n\
                        layouts=[{{group='active',slots=['slot'],icons=['background'],counts=['count'],names=['name'],page='page'}}]"
                    ),
                )
                .with(&string_id, skill_strings.clone())
                .with("icons/mouse.ktx2", mouse_texture.clone());
            let profile = Profile::load(&source, &schema, &definitions)?;
            let rows = items_ui::Rows::from_profile(&profile);
            let options = items_ui::Options::from_profile(&profile);
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            let mut ui = WindowManager::new(registry.clone(), [100, 100], Default::default())?;
            ui.insert_layout("ui/test.cslayout".into(), layout.clone());
            let mut windows = Windows::default();
            windows.register(
                &mut ui,
                items_ui::layouts::Layouts::new(&profile, |_| None),
                1,
                &registry,
            );
            let window = windows.id(NAME).ok_or("missing hotkey window")?;
            ui.show(window, true);
            let tree = &mut ui.window_mut(window).ok_or("missing hotkey tree")?.tree;
            for (id, value) in [("count", "3"), ("name", "Test")] {
                let node = tree.find(["active", id]).ok_or("missing slot text")?;
                tree.node_mut(node).ok_or("missing slot text")?.text = Some(value.into());
            }
            let mut hotkey = Hotkey::new(0, &profile, &rows);
            let slot = (0, 0, 0);
            hotkey.references.insert(slot, Reference::Skill(1));
            hotkey.mouse = Some(slot);
            hotkey.cooldowns.observe(
                &ServerMessage::Cooldowns {
                    full: true,
                    entries: vec![CooldownEntry {
                        key: CooldownKey::Skill,
                        id: 1,
                        remaining: 1.0,
                        total: 1.0,
                    }],
                },
                None,
                |_| None,
                &profile,
                20,
                0.0,
            );
            let text = TextEngine::new(font_roles.clone(), |_| Some(font.clone()))?;
            let mut controls = Controls::new(text, Default::default());
            let mut list = UiDrawList::default();
            hotkey.draw(&core, &ui, &windows, &data, &mut controls, &mut list)?;

            let mut layers: Vec<_> = list
                .quads
                .iter()
                .filter_map(|quad| match (&quad.texture, quad.colour) {
                    (UiTexture::SolidTriangle, _) => Some("pie"),
                    (UiTexture::GlyphAtlas(_), 0xff112233) => Some("count"),
                    (UiTexture::GlyphAtlas(_), 0xff445566) => Some("name"),
                    (texture, _) => texture.asset_id(),
                })
                .collect();
            layers.dedup();
            let expected = if enabled {
                [
                    "icons/background.ktx2",
                    "icons/frame.ktx2",
                    "icons/skill.ktx2",
                    "pie",
                    "icons/frame.ktx2",
                    "icons/mouse.ktx2",
                    "count",
                    "name",
                ]
                .as_slice()
            } else {
                [
                    "icons/background.ktx2",
                    "icons/frame.ktx2",
                    "name",
                    "icons/skill.ktx2",
                    "count",
                    "pie",
                    "icons/mouse.ktx2",
                ]
                .as_slice()
            };
            assert_eq!(layers, expected, "frame_over_slots={enabled}");
        }
        Ok(())
    }

    // IWN-090, Q-1538: `hotkeys.mirror_layouts` writes every layout's slot only without `hotkeys.shared_slots`;
    // with one shared slot set it has no further effect.
    #[test]
    fn q1538_iwn_090_mirror_layouts_has_no_effect_with_shared_slots() -> Result<(), Box<dyn std::error::Error>>
    {
        let catalog = Catalog::new("en")?;
        let tables = BTreeMap::new();
        let player = core::Player::default();
        for shared in [false, true] {
            let source = MemorySource::new()
                .with(MANIFEST_ID, "name='hotkey-mirror'\nversion='1.0.0'\nprofile_api='1.26'")
                .with(
                    "profile/ui/items.toml",
                    "[hotkeys]\nitem_mode='use_skill'\nmirror_layouts=true",
                )
                .with(
                    "profile/controls/controls.toml",
                    format!("[hotkeys]\nshared_slots={shared}\nlayouts=3"),
                )
                .with(
                    "strings/en/items.toml",
                    "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
                );
            let profile = Profile::load(&source, &profile_schema()?, &engine_tables()?)?;
            let rows = items_ui::Rows::from_profile(&profile);
            let options = items_ui::Options::from_profile(&profile);
            assert_eq!(options.hotkey_item_mode, ItemMode::UseSkill);
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            assert_eq!(layouts(&data), 3);
            let mut hotkey = Hotkey::new(0, &profile, &rows);
            assert_eq!(hotkey.shared_slots, shared);
            let reference = Reference::ItemSkill { skill: 7, source: 70 };
            hotkey.assign(&data, (hotkey.slot_layout(), 2, 4), Some(reference));
            let filled: Vec<_> = hotkey.references.keys().copied().collect();
            if shared {
                assert_eq!(
                    filled,
                    [(0, 2, 4)],
                    "shared slots: one slot set, nothing mirrored"
                );
            } else {
                assert_eq!(
                    filled,
                    [(0, 2, 4), (1, 2, 4), (2, 2, 4)],
                    "per-layout slots: mirrored"
                );
            }
            hotkey.assign(&data, (hotkey.slot_layout(), 2, 4), None);
            assert!(
                hotkey.references.is_empty(),
                "shared_slots={shared}: removal clears every written slot"
            );
        }
        Ok(())
    }

    // SKC-045: the light check runs `state`, `form`, `zone`, `mp`, `hp`, `weapon` and `item` without messages.
    // An item slot naming the skill (IWN-092) runs it less `item` and `known`, as the item use's trigger does
    // (SKC-040, Q-1568); a skill slot keeps every check.
    #[test]
    fn skc_045_light_check_runs_state_form_zone_mp_hp_weapon_and_item()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::session::messages::{StatusEntry, state_bits};
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        let skill = |id: u32| RowInput::new(()).with("id", id).with("name", "skills.fixture");
        for row in [
            skill(1),
            skill(2).with("mp_cost", 10u32),
            skill(3).with("mp_cost", 11u32),
            skill(4).with("hp_cost", 9u32),
            skill(5).with("hp_cost", 10u32),
            skill(6).with("zones", vec![5u16]),
            skill(7).with("forms", vec![3u32]),
            skill(8).with("forms", vec![4u32]),
            skill(9).with("no_form", true),
            skill(10).with("item", 70u32).with("item_count", 2u16),
            skill(11).with("item", 70u32).with("item_count", 3u16),
            skill(12).with("require_item", 70u32),
            skill(13).with("require_item", 71u32),
            skill(14).with("weapon_any", true),
            skill(15).with("flags", vec!["usable_silenced"]),
            // Not known (level 0 below 99), and its item cost is not carried.
            skill(16).with("required", 99u16).with("item", 71u32),
        ] {
            assert!(skills.push_row(row));
        }
        let mut statuses = TableBuilder::new(definitions.get("statuses").ok_or("missing statuses schema")?);
        assert!(
            statuses.push_row(
                RowInput::new(())
                    .with("id", 1u32)
                    .with("key", "stun")
                    .with("states", vec!["stunned"])
            )
        );
        let tables = BTreeMap::from([
            (
                "skills".into(),
                Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
            ),
            (
                "statuses".into(),
                Table::from_bytes(statuses.finish(&NoResolver)?.bytes())?,
            ),
        ]);
        let catalog = Catalog::new("en")?;
        let source = MemorySource::new().with(
            MANIFEST_ID,
            "name='light-check'\nversion='1.0.0'\nprofile_api='1.26'",
        );
        let profile = Profile::load(&source, &profile_schema()?, &definitions)?;
        let rows = items_ui::Rows::from_profile(&profile);
        let options = items_ui::Options::from_profile(&profile);
        let mut copy = Copy::default();
        copy.areas.insert(1, 4);
        copy.slots.insert(
            (1, 0),
            ItemInst {
                serial: 1,
                item: 70,
                count: 2,
                durability: 0,
                state: 0,
                expires: None,
                props: Vec::new(),
            },
        );
        let mut hotkey = Hotkey::new(10, &profile, &rows);
        // The skills that pass in a skill slot, then in an item slot naming them.
        let check = |hotkey: &Hotkey, player: &core::Player, zone: u16| {
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player,
                rows: &rows,
                options: &options,
            };
            let skill_slots: Vec<u32> = (1..=16)
                .filter(|&skill| hotkey.skills.light_check(&copy, &data, skill, zone, false))
                .collect();
            let item_slots: Vec<u32> = (1..=16)
                .filter(|&skill| hotkey.skill_usable(&copy, &data, skill, zone))
                .collect();
            (skill_slots, item_slots)
        };
        let player = core::Player {
            hp: 10,
            ..core::Player::default()
        };
        // mp 10 pays 10 and not 11; hp 10 pays 9 and not 10 (the cost must leave the player alive); zone 5 is
        // listed; form 0 passes `no_form` but not a form list; 2 of item 70 carried, 71 not; no weapon worn.
        // Item slots skip `item`, so 11, 13 and 16 pass there.
        assert_eq!(
            check(&hotkey, &player, 5),
            (
                vec![1, 2, 4, 6, 9, 10, 12, 15],
                vec![1, 2, 4, 6, 9, 10, 11, 12, 13, 15, 16]
            )
        );
        assert_eq!(
            check(&hotkey, &player, 6),
            (
                vec![1, 2, 4, 9, 10, 12, 15],
                vec![1, 2, 4, 9, 10, 11, 12, 13, 15, 16]
            ),
            "zone 6 is not listed"
        );
        // Skill 16 is not known, and its item slot is still lit: item slots skip `known` too.
        {
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            let row = skill_row(&data, 16).ok_or("missing skill 16")?;
            assert!(
                !hotkey.skills.rules.known(Some(&copy), &data, row),
                "skill 16 is not known"
            );
            assert!(hotkey.skills.rules.known(
                Some(&copy),
                &data,
                skill_row(&data, 1).ok_or("missing skill 1")?
            ));
        }
        let formed = core::Player {
            form: 3,
            ..core::Player {
                hp: 10,
                ..core::Player::default()
            }
        };
        assert_eq!(
            check(&hotkey, &formed, 5),
            (
                vec![1, 2, 4, 6, 7, 10, 12, 15],
                vec![1, 2, 4, 6, 7, 10, 11, 12, 13, 15, 16]
            ),
            "form 3"
        );

        // `state`: the own state bits, and statuses whose `states` stun or silence.
        hotkey.skills.rules.state = state_bits::SILENCED;
        assert_eq!(
            check(&hotkey, &player, 5),
            (vec![15], vec![15]),
            "silenced: only `usable_silenced`"
        );
        hotkey.skills.rules.state = state_bits::STUNNED;
        assert_eq!(check(&hotkey, &player, 5), (vec![], vec![]), "stunned");
        hotkey.skills.rules.state = 0;
        let stun = StatusEntry {
            instance: 4,
            status: 1,
            skill: None,
            item: None,
            beneficial: false,
            remaining: None,
            total: None,
            cancellable: false,
            form: None,
            extended: false,
        };
        hotkey.skills.rules.observe(&ServerMessage::StatusUpdate {
            full: true,
            set: vec![stun],
            removed: Vec::new(),
        });
        assert_eq!(check(&hotkey, &player, 5), (vec![], vec![]), "a stunning status");
        hotkey.skills.rules.observe(&ServerMessage::StatusUpdate {
            full: false,
            set: Vec::new(),
            removed: vec![4],
        });
        hotkey.skills.rules.mp = 11;
        assert_eq!(
            check(&hotkey, &player, 5),
            (
                vec![1, 2, 3, 4, 6, 9, 10, 12, 15],
                vec![1, 2, 3, 4, 6, 9, 10, 11, 12, 13, 15, 16]
            ),
            "mp 11"
        );
        Ok(())
    }

    // SKC-033, SKC-045 (SKS-031 step 7, Q-1741): a skill whose `forms` holds only a transformation form and that sets
    // `no_form` is lit in no form and in that form, and validation keeps it even when it is not known; without
    // `no_form` it is lit only in the form.
    #[test]
    fn skc_033_no_form_skill_with_a_form_list_is_lit_and_kept_outside_the_form()
    -> Result<(), Box<dyn std::error::Error>> {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        let skill = |id: u32| {
            RowInput::new(())
                .with("id", id)
                .with("name", "skills.fixture")
                .with("forms", vec![3u32])
        };
        for row in [
            skill(1).with("no_form", true),
            skill(2),
            skill(3).with("no_form", true).with("required", 99u16),
        ] {
            assert!(skills.push_row(row));
        }
        let tables = BTreeMap::from([(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
        )]);
        let catalog = Catalog::new("en")?;
        let files = MemorySource::new().with(
            MANIFEST_ID,
            "name='hotkey-no-form'\nversion='1.0.0'\nprofile_api='1.26'",
        );
        let profile = Profile::load(&files, &profile_schema()?, &definitions)?;
        let rows = items_ui::Rows::from_profile(&profile);
        let options = items_ui::Options::from_profile(&profile);
        let copy = Copy::default();
        let hotkey = Hotkey::new(10, &profile, &rows);
        for (form, lit) in [(0, vec![1]), (3, vec![1, 2]), (4, vec![])] {
            let player = core::Player {
                form,
                hp: 10,
                ..core::Player::default()
            };
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &tables,
                catalog: &catalog,
                language: "en",
                player: &player,
                rows: &rows,
                options: &options,
            };
            let skill_slots: Vec<u32> = [1, 2]
                .into_iter()
                .filter(|&skill| hotkey.skills.light_check(&copy, &data, skill, 1, false))
                .collect();
            let item_slots: Vec<u32> = [1, 2]
                .into_iter()
                .filter(|&skill| hotkey.skill_usable(&copy, &data, skill, 1))
                .collect();
            assert_eq!((&skill_slots, &item_slots), (&lit, &lit), "form {form}");
            assert!(!hotkey.skills.rules.known(
                Some(&copy),
                &data,
                skill_row(&data, 3).ok_or("missing skill 3")?
            ));
            assert!(
                (1..=3).all(|skill| hotkey
                    .skills
                    .keep(Some(&copy), &data, skill, HotkeyPolicy::Validate)),
                "form {form}: validation keeps every skill with a form list"
            );
        }
        Ok(())
    }

    // IWN-091, IWN-093, HUD-171, ISV-034: an item slot counts and uses the carried non-worn places, and a skill slot
    // (SKC-032) the carried places, worn ones included. Both read the one shared walk, so a place that does not
    // exist (past the bag's size) is in neither, and storage is in neither.
    #[test]
    fn iwn_091_item_slots_read_the_shared_carried_walk_without_the_worn_area()
    -> Result<(), Box<dyn std::error::Error>> {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        assert!(
            skills.push_row(
                RowInput::new(())
                    .with("id", 1u32)
                    .with("name", "skills.fixture")
                    .with("item", 70u32)
            )
        );
        let tables = BTreeMap::from([(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
        )]);
        let catalog = Catalog::new("en")?;
        let files = MemorySource::new().with(
            MANIFEST_ID,
            "name='hotkey-carried'\nversion='1.0.0'\nprofile_api='1.26'",
        );
        let profile = Profile::load(&files, &profile_schema()?, &definitions)?;
        let rows = items_ui::Rows::from_profile(&profile);
        let options = items_ui::Options::from_profile(&profile);
        let player = core::Player::default();
        let data = Data {
            profile: &profile,
            item_profile: None,
            tables: &tables,
            catalog: &catalog,
            language: "en",
            player: &player,
            rows: &rows,
            options: &options,
        };
        // The empty profile's areas: 0 worn (no equipment slots table: places 0 and 1), 1 bag, 2 storage.
        let mut copy = Copy::default();
        copy.areas.extend([(0, 2), (1, 4), (2, 96)]);
        for (place, count) in [((1, 2), 3), ((1, 0), 2), ((1, 5), 7), ((0, 1), 11), ((2, 0), 100)] {
            copy.slots.insert(
                place,
                ItemInst {
                    serial: u64::from(count),
                    item: 70,
                    count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        let places: Vec<Place> = carried(&copy, &data).map(|(at, _)| at).collect();
        assert_eq!(
            places,
            [(1, 0), (1, 2)],
            "item slots: the bag's existing places, not bag place 5 (past its 4), worn or storage"
        );
        assert_eq!(
            source(&copy, &data, Reference::Item(70)).map(|(at, _)| at),
            Some((1, 0)),
            "an item slot uses the first carried non-worn place holding the item"
        );
        let hotkey = Hotkey::new(10, &profile, &rows);
        assert_eq!(
            hotkey.count(&copy, &data, Reference::Skill(1)),
            Some(2 + 3 + 11),
            "a skill slot counts ISV-034's carried places, the worn one included"
        );
        Ok(())
    }
}
