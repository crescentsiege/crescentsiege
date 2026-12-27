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
        skills_ui::{HotkeyPolicy, SlotTooltip, hotkey_bar},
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
    /// The authored UIS-040 tooltip text and colour of each slot area whose tooltip a filled slot replaced.
    tooltips: BTreeMap<NodeId, (Option<TextValue>, Option<u32>)>,
    pub(crate) skills: Skills,
    pub(crate) cooldowns: crate::skills::cooldown::Cooldowns,
    dirty: bool,
    restored: bool,
    clear_skills_on_restore: bool,
    move_requests: BTreeSet<u16>,
    pub(crate) ready_at: f64,
    /// TST-050 (dev): what became of each `hotkey:N` press, while a played sequence traces them.
    #[cfg(feature = "dev")]
    pub(crate) trace: Option<PressTrace>,
}

/// TST-050 (dev, a played sequence's notes): the lines, `hotkey:N: what happened`, since they were last taken, and
/// the skill checks' outcome of the skill a press handed on.
#[cfg(feature = "dev")]
#[derive(Debug, Default)]
pub(crate) struct PressTrace {
    pub(crate) lines: Vec<String>,
    pub(crate) skill: Option<String>,
}

#[cfg(feature = "dev")]
impl PressTrace {
    /// Each `hotkey:N` action of `actions` was taken by `by` before the bar saw it.
    pub(crate) fn taken(&mut self, actions: &[String], by: &str) {
        for action in actions.iter().filter(|action| action.starts_with("hotkey:")) {
            self.lines.push(format!("{action}: taken by {by}"));
        }
    }
}

/// TST-050 (dev): the bar's line of a played sequence's notes at t = 0: its active page and each filled slot.
#[cfg(feature = "dev")]
pub(crate) fn bar_note(page: u8, pages: u8, filled: &[(u8, u8, String)]) -> String {
    let slots = if filled.is_empty() {
        "no slot filled".to_owned()
    } else {
        filled
            .iter()
            .map(|(page, slot, what)| format!("page {page} slot {slot} {what}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("hotkey bar at t = 0: page {page} of {pages} active; {slots}")
}

#[cfg(feature = "dev")]
impl Reference {
    fn describe(self) -> String {
        match self {
            Self::Item(item) => format!("item {item}"),
            Self::ItemSkill { skill, source } => format!("item {source} (skill {skill})"),
            Self::Skill(skill) => format!("skill {skill}"),
        }
    }
}

/// REF-020A: what a replay start's `hotkeys` entry puts on the bar: a skill, or (Q-1803) a carried item.
#[cfg(feature = "dev")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayKey {
    Skill(u32),
    Item(u32),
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

    /// REF-020A: a replay start's bar: its page, its `hotkeys` entries and the learned skills it checks. Q-1803: an item
    /// entry is put on the bar as [`Hotkey::restore`] puts a saved `item:` slot (the item, or in mode `use_skill` its
    /// `use_skill`), so the slot shows IWN-091's count; an item the character does not carry is noted and left off.
    #[cfg(feature = "dev")]
    pub(crate) fn setup_replay(
        &mut self,
        copy: &Copy,
        data: &Data<'_>,
        page: Option<u8>,
        keys: impl Iterator<Item = (u8, u8, ReplayKey)>,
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
        for (page, slot, key) in keys {
            if !(1..=pages(data)).contains(&page) || !(1..=slots(data)).contains(&slot) {
                return Err(format!("hotkey page {page}, slot {slot} is outside this profile's bar").into());
            }
            let reference = match key {
                ReplayKey::Skill(skill) if skill_row(data, skill).is_none() => {
                    differences.push(format!(
                        "unmapped hotkey skill id {skill} at page {page}, slot {slot}"
                    ));
                    continue;
                }
                ReplayKey::Skill(skill) => Reference::Skill(skill),
                ReplayKey::Item(item) if held_count(copy, data, item).is_none() => {
                    differences.push(format!(
                        "hotkey page {page} slot {slot}: item {item} is not in the bag; left off (Q-1803)"
                    ));
                    continue;
                }
                ReplayKey::Item(item) => match reference_for(data, item) {
                    Some(reference) => reference,
                    None => {
                        differences.push(format!(
                            "hotkey page {page} slot {slot}: item {item} has no use_skill for the bar's use_skill \
                             mode; left off (Q-1803)"
                        ));
                        continue;
                    }
                },
            };
            let key = (self.slot_layout(), page - 1, slot - 1);
            self.reserved.remove(&key);
            self.assign(data, key, Some(reference));
        }
        Ok(differences)
    }

    pub(crate) fn restored(&self) -> bool {
        self.restored
    }

    /// TST-050 (dev): [`bar_note`] for the bar as it stands: the slots of the layout it shows, a held-back saved
    /// slot as its saved reference.
    #[cfg(feature = "dev")]
    pub(crate) fn bar_report(&self, data: &Data<'_>) -> String {
        let layout = self.slot_layout();
        let mut filled: Vec<_> =
            self.references
                .iter()
                .filter(|((at, ..), _)| *at == layout)
                .map(|(&(_, page, slot), reference)| (page + 1, slot + 1, reference.describe()))
                .chain(
                    self.reserved.iter().filter(|((at, ..), _)| *at == layout).map(
                        |(&(_, page, slot), saved)| (page + 1, slot + 1, format!("{saved} (held back)")),
                    ),
                )
                .collect();
        filled.sort_by_key(|&(page, slot, _)| (page, slot));
        bar_note(self.page + 1, pages(data), &filled)
    }

    /// TST-050 (dev): what a press of slot `key` did, in a few words.
    #[cfg(feature = "dev")]
    fn press_note(&self, key: Slot, used: Option<&Use>) -> String {
        let (_, page, slot) = key;
        let at = format!("page {} slot {}", page + 1, slot + 1);
        match (self.references.get(&key), used) {
            (None, _) => match self.reserved.get(&key) {
                Some(saved) => format!("{at} holds {saved}, held back, so nothing is used"),
                None => format!("{at} is empty"),
            },
            (Some(Reference::Skill(skill)), _) => format!("{at} skill {skill}: to the skill checks"),
            (Some(reference), Some(Use::Item(_))) => format!("{at} {}: item use sent", reference.describe()),
            (Some(reference), _) => format!(
                "{at} {}: not used (not ready, refused, or not allowed in this zone)",
                reference.describe()
            ),
        }
    }

    #[cfg(feature = "dev")]
    fn trace_line(&mut self, action: &str, line: String) {
        if let Some(trace) = &mut self.trace {
            trace.lines.push(format!("{action}: {line}"));
        }
    }

    #[cfg(feature = "dev")]
    fn trace_taken(&mut self, actions: &[String], by: &str) {
        if let Some(trace) = &mut self.trace {
            trace.taken(actions, by);
        }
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

    /// The layout the bar shows (SKC-036).
    pub(crate) fn layout(&self) -> u8 {
        self.layout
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
            #[cfg(feature = "dev")]
            self.trace_taken(input.actions, "nothing: the profile has no hotkey bar window");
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
            #[cfg(feature = "dev")]
            self.trace_taken(input.actions, "the bar's page or layout buttons this frame");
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
            Drop::Captured => {
                #[cfg(feature = "dev")]
                self.trace_taken(
                    input.actions,
                    "the skill window's pointer (a skill picked up, dragged or right-pressed this frame)",
                );
                return (true, Vec::new());
            }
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
            #[cfg(feature = "dev")]
            self.trace_taken(
                input.actions,
                "a skill dropped on the bar from the skill window this frame",
            );
            return (true, Vec::new());
        }
        let mut effects = Vec::new();
        if !blocked && !core.locked(window) && core.count.is_none() {
            for action in input.actions {
                let Some(number) = action.strip_prefix("hotkey:") else {
                    continue;
                };
                let Some(slot) = number
                    .parse::<u8>()
                    .ok()
                    .and_then(|slot| slot.checked_sub(1))
                    .filter(|&slot| slot < slots(data))
                else {
                    #[cfg(feature = "dev")]
                    self.trace_line(action, format!("not one of the bar's {} slots", slots(data)));
                    continue;
                };
                let key = (self.slot_layout(), self.page, slot);
                let used = self.use_slot(core, data, key, window, &input);
                #[cfg(feature = "dev")]
                {
                    let note = self.press_note(key, used.as_ref());
                    self.trace_line(action, note);
                }
                effects.extend(used);
            }
            if input.world_double
                && let Some(key) = self.mouse
            {
                effects.extend(self.use_slot(core, data, key, window, &input));
            }
        }
        #[cfg(feature = "dev")]
        if blocked || core.locked(window) || core.count.is_some() {
            self.trace_taken(
                input.actions,
                if blocked {
                    "a window that blocks the bar (hotkeys.blocking_windows)"
                } else if core.locked(window) {
                    "the bar's lock (a pending item request)"
                } else {
                    "an open item count prompt"
                },
            );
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

/// IWN-091's count of item `id` by `hotkeys.count_mode` over the carried non-worn places: `total` sums them,
/// `first` takes the first place holding it. Gives that first place's item with the count, or `None` when no
/// place holds it. Item slots and skill slots (SKC-032) both count through here.
fn held_count<'a>(copy: &'a Copy, data: &Data<'_>, id: u32) -> Option<(&'a ItemInst, u64)> {
    let mut held = carried(copy, data)
        .filter(|(_, item)| item.item == id)
        .map(|(_, item)| item);
    let item = held.next()?;
    let first = u64::from(item.count);
    let count = match data.options.hotkey_count_mode {
        CountMode::Total => first + held.map(|item| u64::from(item.count)).sum::<u64>(),
        CountMode::First => first,
    };
    Some((item, count))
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
    } else if data.player.dead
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
    hotkey_bar::layout_count(profile, &rows.hotkey_layouts)
}

fn start_layout(profile: &cs_profile::Profile, rows: &cs_profile::engine::items_ui::Rows) -> u8 {
    hotkey_bar::start_layout(profile, &rows.hotkey_layouts)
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
                // SKC-032: a skill slot shows IWN-091's count of its consumed item by `hotkeys.count_mode`,
                // as an item slot does; with none carried it shows 0.
                let id = integer(skill_row(data, skill)?.get("item"))?;
                return Some(held_count(copy, data, id).map_or(0, |(_, count)| count));
            }
            Reference::Item(id) => id,
            Reference::ItemSkill { skill, .. } => integer(skill_row(data, skill)?.get("item"))?,
        };
        let (item, count) = held_count(copy, data, id)?;
        // IWN-006 (Q-2247): a slot counts the bag's units (IWN-091), not what an opening filled in, so the bar's
        // slots skip the `opening` rows.
        data.count_total(item, NAME, CellRole::Hotkey, count, false)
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
            // SKC-036 (Q-2226): the groups hidden and shown are the ones `cs-viewer` shows at world entry.
            let groups = hotkey_bar::layout_groups(
                &crate::hud::windows::BindingTree(&window.tree),
                &roles,
                &rows.hotkey_layouts,
                self.layout,
            );
            for group in &groups {
                window.tree.set_hidden(group.node, group.hidden);
                if let Some(node) = window.tree.node_mut(group.node) {
                    node.pointer_children = true;
                }
            }
            if let Some(row) = rows.hotkey_layouts.get(usize::from(self.layout)) {
                let group = groups
                    .iter()
                    .find(|group| group.layout == usize::from(self.layout))
                    .map(|group| group.node);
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
        let options = cs_profile::engine::skills_ui::Options::from_profile(data.profile);
        let count_effect = options.count_effect;
        // SKC-032 (Q-2022): with `name_description` a filled skill slot carries `[name] description` in this colour.
        let slot_tooltip_colour = (options.slot_tooltip == SlotTooltip::NameDescription)
            .then(|| cs_profile::engine::skills_ui::Settings::from_profile(data.profile).slot_tooltip_colour);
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
            // SKC-032: the slot area's UIS-040 tooltip. A skill slot (an item's use-skill included) carries
            // `[name] description` in `hotkeys.slot_tooltip_colour` under `name_description` (Q-2022), whether or
            // not the layout has a name text; otherwise a filled slot without a name text shows its name in the
            // area's own tooltip colour. An emptied slot gets its authored tooltip back.
            let tooltip = match (reference, slot_tooltip_colour) {
                (Some(Reference::Skill(skill) | Reference::ItemSkill { skill, .. }), Some(colour)) => {
                    let description = skill_row(data, skill)
                        .and_then(|row| hotbar::localized(data, row, "description"))
                        .unwrap_or_default();
                    let name = name.as_deref().unwrap_or_default();
                    Some((Some(format!("[{name}] {description}")), Some(colour)))
                }
                (Some(_), _) if binding.name.is_none() => Some((name, None)),
                _ => None,
            };
            if let Some(node) = window.tree.node_mut(binding.area) {
                if let Some((text, colour)) = tooltip {
                    let authored = self
                        .tooltips
                        .entry(binding.area)
                        .or_insert_with(|| (node.tooltip.clone(), node.tooltip_colour));
                    node.tooltip_colour = colour.or(authored.1);
                    node.tooltip = text.map(TextValue::Literal);
                } else if let Some((tooltip, colour)) = self.tooltips.remove(&binding.area) {
                    node.tooltip = tooltip;
                    node.tooltip_colour = colour;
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
                // SKC-032: greyed like the window (SKC-013, Q-2048): the icon lit, then the cover over it, before
                // the slot's count and cooldown.
                hotbar::draw_skill_icon(data.profile, list, icon, rect, u32::MAX);
                if !enabled {
                    hotbar::draw_disabled_cover(
                        list,
                        rect,
                        cs_profile::engine::skills_ui::Settings::from_profile(data.profile).disabled_colour,
                    );
                }
            }
        } else if let Reference::ItemSkill { skill, .. } = reference
            && let Some(icon) = skill_row(data, skill).and_then(hotbar::icon)
        {
            // SKC-032: a slot made from an item in `use_skill` mode draws its use-skill's own icon through
            // `skills.icon_uv`, as any skill slot does. It is disabled by IWN-092 (the item not held, or the skill
            // failing its light check) and then covered as any skill slot is, by `skills.window.disabled_colour`
            // (Q-2053; `iwn.tint_disabled` is only for `item`-mode slots, IWN-005).
            hotbar::draw_skill_icon(data.profile, list, icon, rect, u32::MAX);
            let disabled = self.pressed.map(|drag| drag.slot) != Some(key)
                && !self.usable.get(&key).copied().unwrap_or(false);
            if disabled {
                hotbar::draw_disabled_cover(
                    list,
                    rect,
                    cs_profile::engine::skills_ui::Settings::from_profile(data.profile).disabled_colour,
                );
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
            // SKC-032 (Q-2053): a `use_skill` slot whose skill has no icon draws its item's icon, but it is still a
            // skill slot, so it is covered by `skills.window.disabled_colour`, not `iwn.tint_disabled`.
            let skill_slot = matches!(reference, Reference::ItemSkill { .. });
            data.draw_cell_icon(
                list,
                item,
                NAME,
                Some(CellRole::Hotkey),
                rect,
                disabled && !skill_slot,
            );
            if disabled && skill_slot {
                hotbar::draw_disabled_cover(
                    list,
                    rect,
                    cs_profile::engine::skills_ui::Settings::from_profile(data.profile).disabled_colour,
                );
            }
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

    /// TST-050 (dev): the sequence notes' bar line names the active page and each filled slot, a synthetic one here;
    /// a bar with none says so.
    #[cfg(feature = "dev")]
    #[test]
    fn tst_050_the_bar_note_names_the_page_and_each_filled_slot() {
        assert_eq!(
            bar_note(
                1,
                8,
                &[
                    (1, 1, Reference::Skill(105510).describe()),
                    (2, 4, "item 610".into())
                ]
            ),
            "hotkey bar at t = 0: page 1 of 8 active; page 1 slot 1 skill 105510, page 2 slot 4 item 610"
        );
        assert_eq!(
            bar_note(3, 8, &[]),
            "hotkey bar at t = 0: page 3 of 8 active; no slot filled"
        );
        let mut trace = PressTrace::default();
        trace.taken(
            &["hotkey:2".to_owned(), "attack".to_owned()],
            "an open item count prompt",
        );
        assert_eq!(trace.lines, ["hotkey:2: taken by an open item count prompt"]);
    }

    // SKC-036, ENG-160 (Q-2226): at world entry the bar shows only the group of `hotkeys.window.start_layout` (the
    // first layout when the setting names none of the bar's), and hides the others, as the shared
    // `hotkey_bar::layout_groups` gives them, the code `cs-viewer` draws the bar's entry state with.
    // Q-2226
    #[test]
    fn skc_036_q2226_world_entry_shows_only_the_start_group() -> Result<(), Box<dyn std::error::Error>> {
        const LAYOUT: &str = r#"
format=1
design_size=[100,100]
[root]
kind='window'
rect=[0,0,100,100]
[[root.children]]
id='group_a'
kind='window'
rect=[0,0,50,50]
[[root.children.children]]
id='slot'
kind='area'
area_kind='fixture'
rect=[0,0,20,20]
[[root.children]]
id='group_b'
kind='window'
rect=[50,0,100,50]
[[root.children.children]]
id='slot'
kind='area'
area_kind='fixture'
rect=[50,0,70,20]
"#;
        let layout = layout::read(LAYOUT.as_bytes())?;
        let registry = registry::read(b"[hotkeys]\nlayout='ui/test.cslayout'")?;
        let definitions = engine_tables()?;
        let schema = profile_schema()?;
        for (start, shown) in [(None, 0), (Some(0), 0), (Some(1), 1), (Some(3), 0)] {
            let start_line = start.map_or_else(String::new, |start| format!("start_layout={start}\n"));
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='hotkey-start'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
                )
                .with(
                    "profile/skills.toml",
                    format!(
                        "[hotkeys.window]\n{start_line}layouts=[\
                         {{group='group_a',slots=['slot'],icons=[],counts=[],names=[],page='page'}},\
                         {{group='group_b',slots=['slot'],icons=[],counts=[],names=[],page='page'}}]"
                    ),
                )
                .with("strings/en/skills.toml", "skills.class.offer='Change class?'");
            let profile = Profile::load(&source, &schema, &definitions)?;
            let rows = items_ui::Rows::from_profile(&profile);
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
            let hotkey = Hotkey::new(0, &profile, &rows);
            assert_eq!(hotkey.layout, shown, "start_layout={start:?}");
            hotkey.sync_layout(&mut ui, &windows, &profile, &rows);
            let tree = &ui.window(window).ok_or("missing hotkey tree")?.tree;
            let hidden = |group: &str| {
                tree.find([group])
                    .and_then(|node| tree.node(node))
                    .map(|node| node.hidden)
            };
            let state = [hidden("group_a"), hidden("group_b")];
            assert_eq!(
                state,
                [Some(shown != 0), Some(shown != 1)],
                "start_layout={start:?}"
            );
            let shared = hotkey_bar::layout_groups(
                &crate::hud::windows::BindingTree(tree),
                &hotkey_bar::bindings(&profile),
                &rows.hotkey_layouts,
                hotkey_bar::start_layout(&profile, &rows.hotkey_layouts),
            );
            assert_eq!(shared.len(), 2);
            for group in shared {
                assert_eq!(
                    tree.node(group.node).map(|node| node.hidden),
                    Some(group.hidden),
                    "start_layout={start:?} layout {}",
                    group.layout
                );
            }
        }
        Ok(())
    }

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
                    "name='hotkey-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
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

    // SKC-032, SKC-013 (Q-2048): a skill slot failing the light check (SKC-045) draws its icon lit, then one flat
    // quad of `skills.window.disabled_colour` (0xa0282828) over the icon's rectangle, before the slot's count and
    // cooldown pie; a lit slot draws no cover.
    #[test]
    fn skc_032_disabled_skill_slot_is_drawn_lit_then_covered_by_a_blended_quad()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::session::messages::state_bits;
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
id='slot'
kind='area'
area_kind='fixture'
rect=[10,20,42,52]
[[root.children.children]]
id='count'
kind='text'
font={role='ui',size=12}
colour=0xff112233
rect=[10,20,42,52]
"#;
        let layout = layout::read(LAYOUT.as_bytes())?;
        let registry = registry::read(b"[hotkeys]\nlayout='ui/test.cslayout'")?;
        let definitions = engine_tables()?;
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
        let catalog = Catalog::new("en")?;
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='hotkey-cover'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with(
                "profile/skills.toml",
                "[hotkeys.window]\nlayouts=[{group='active',slots=['slot'],icons=[],counts=['count'],names=[],page='page'}]",
            )
            .with("strings/en/skills.toml", "skills.class.offer='Change class?'");
        let profile = Profile::load(&source, &profile_schema()?, &definitions)?;
        let rows = items_ui::Rows::from_profile(&profile);
        let options = items_ui::Options::from_profile(&profile);
        let player = core::Player::default();
        let core = Core::default();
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
        ui.insert_layout("ui/test.cslayout".into(), layout);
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
        let count = tree.find(["active", "count"]).ok_or("missing count")?;
        tree.node_mut(count).ok_or("missing count")?.text = Some("3".into());
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'")?;
        let mut hotkey = Hotkey::new(0, &profile, &rows);
        hotkey.references.insert((0, 0, 0), Reference::Skill(1));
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
        let rect = [10.0, 20.0, 42.0, 52.0];
        for stunned in [false, true] {
            hotkey.skills.rules.state = if stunned { state_bits::STUNNED } else { 0 };
            let text = TextEngine::new(font_roles.clone(), |_| Some(font.clone()))?;
            let mut controls = Controls::new(text, Default::default());
            let mut list = UiDrawList::default();
            hotkey.draw(&core, &ui, &windows, &data, &mut controls, &mut list)?;
            let mut layers: Vec<_> = list
                .quads
                .iter()
                .filter_map(|quad| match (&quad.texture, quad.colour) {
                    (UiTexture::SolidTriangle, _) => Some(("pie", None)),
                    (UiTexture::GlyphAtlas(_), 0xff11_2233) => Some(("count", None)),
                    (UiTexture::Solid, colour) => Some(("cover", Some((quad.rect, colour)))),
                    (texture, colour) => Some((texture.asset_id()?, Some((quad.rect, colour)))),
                })
                .collect();
            layers.dedup();
            let icon = ("icons/skill.ktx2", Some((rect, u32::MAX)));
            let expected = if stunned {
                vec![
                    icon,
                    ("cover", Some((rect, 0xa028_2828))),
                    ("count", None),
                    ("pie", None),
                ]
            } else {
                vec![icon, ("count", None), ("pie", None)]
            };
            assert_eq!(layers, expected, "stunned={stunned}");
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
                .with(MANIFEST_ID, "name='hotkey-mirror'\nversion='1.0.0'\nprofile_api='3.0'")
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
            "name='light-check'\nversion='1.0.0'\nprofile_api='3.0'",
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
            "name='hotkey-no-form'\nversion='1.0.0'\nprofile_api='3.0'",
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
    // (SKC-032) counts the same places (Q-1756). Both read the one shared walk, so a place that does not exist (past
    // the bag's size) is in neither, and storage is in neither.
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
            "name='hotkey-carried'\nversion='1.0.0'\nprofile_api='3.0'",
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
            Some(2 + 3),
            "a skill slot counts the carried non-worn places, as an item slot does"
        );
        Ok(())
    }

    /// Q-1756's synthetic bag: skill 1 consumes item 70; bag places 0 and 3 hold 9,991 each, the worn place 1 holds
    /// 11 and storage 100. Every count rule shows the count. Gives the hotbar count of `reference` under `mode`.
    fn q1756_count(mode: CountMode, reference: Reference) -> Result<Option<u64>, Box<dyn std::error::Error>> {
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
            "name='hotkey-count-mode'\nversion='1.0.0'\nprofile_api='3.0'",
        );
        let profile = Profile::load(&files, &profile_schema()?, &definitions)?;
        let mut rows = items_ui::Rows::from_profile(&profile);
        rows.count_rules = vec![items_ui::CountRule {
            when: String::new(),
            show: items_ui::CountDisplay::Count,
            windows: Vec::new(),
            roles: Vec::new(),
            hide_at_most: None,
            opening: false,
        }];
        let mut options = items_ui::Options::from_profile(&profile);
        options.hotkey_count_mode = mode;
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
        // The empty profile's areas: 0 worn (places 0 and 1), 1 bag (4 places), 2 storage.
        let mut copy = Copy::default();
        copy.areas.extend([(0, 2), (1, 4), (2, 96)]);
        for (serial, (place, count)) in [((1, 3), 9991), ((1, 0), 9991), ((0, 1), 11), ((2, 0), 100)]
            .into_iter()
            .enumerate()
        {
            copy.slots.insert(
                place,
                ItemInst {
                    serial: serial as u64 + 1,
                    item: 70,
                    count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        Ok(Hotkey::new(10, &profile, &rows).count(&copy, &data, reference))
    }

    // SKC-032: a slot made from an item in `use_skill` mode draws its use-skill's own icon through `skills.icon_uv`,
    // with the item slot's disabled tint when unusable; a use-skill without an icon falls back to the item icon
    // through `iwn.icon_uv`.
    #[test]
    fn skc_032_use_skill_slot_draws_the_skill_icon() -> Result<(), Box<dyn std::error::Error>> {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        for row in [
            RowInput::new(())
                .with("id", 1u32)
                .with("name", "skills.fixture")
                .with("icon", "icons/use-skill.ktx2")
                .with("item", 70u32),
            RowInput::new(())
                .with("id", 2u32)
                .with("name", "skills.fixture")
                .with("item", 71u32),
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
            "name='hotkey-use-skill-icon'\nversion='1.0.0'\nprofile_api='3.0'",
        );
        let profile = Profile::load(&files, &profile_schema()?, &definitions)?;
        let rows = items_ui::Rows::from_profile(&profile);
        let mut options = items_ui::Options::from_profile(&profile);
        options.icon_missing = Some("icons/item.ktx2");
        options.icon_uv = [0.0, 0.0, 0.703125, 0.703125];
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
        let core = Core::default();
        let skill_uv = cs_profile::engine::skills_ui::icon_uv(&profile);
        assert_ne!(options.icon_uv, skill_uv);
        let rect = [0.0, 0.0, 32.0, 32.0];
        let drawn = |hotkey: &Hotkey, reference| {
            let mut list = UiDrawList::default();
            hotkey.draw_reference(&core, &data, &mut list, ((0, 0, 0), reference), rect);
            list.quads
                .iter()
                .map(|quad| (quad.texture.asset_id().map(str::to_owned), quad.uv))
                .collect::<Vec<_>>()
        };
        let mut hotkey = Hotkey::new(10, &profile, &rows);
        hotkey.usable.insert((0, 0, 0), true);
        assert_eq!(
            drawn(&hotkey, Reference::ItemSkill { skill: 1, source: 70 }),
            [(Some("icons/use-skill.ktx2".into()), skill_uv)],
            "the use-skill's own icon"
        );
        assert_eq!(
            drawn(&hotkey, Reference::ItemSkill { skill: 2, source: 71 }),
            [(Some("icons/item.ktx2".into()), options.icon_uv)],
            "no skill icon: the item icon"
        );
        hotkey.usable.insert((0, 0, 0), false);
        let disabled = drawn(&hotkey, Reference::ItemSkill { skill: 1, source: 70 });
        assert_eq!(disabled.len(), 2, "the icon and the disabled tint: {disabled:?}");
        assert_eq!(disabled[1].0, None);
        Ok(())
    }

    // SKC-032, IWN-091 (Q-1756): a skill slot's count of its consumed item follows `hotkeys.count_mode` as an item
    // slot's does. `first` shows the first bag place's 9991 of two 9,991 stacks; `total` shows the full 19982 (the
    // count text is the whole decimal; a text wider than its rectangle is cut by UIS-033 when drawn).
    #[test]
    fn q1756_skc_032_skill_slot_count_follows_count_mode() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            q1756_count(CountMode::First, Reference::Skill(1))?,
            Some(9991),
            "first: the first bag place holding the skill's item"
        );
        assert_eq!(
            q1756_count(CountMode::Total, Reference::Skill(1))?,
            Some(19982),
            "total: both bag stacks, not the worn place or storage"
        );
        Ok(())
    }

    /// Q-1803 (REF-020A): a replay start's item entry goes on the bar as the hotkey restore puts a saved item slot,
    /// so the slot shows IWN-091's count by `hotkeys.count_mode` (Q-1756); an item the character does not carry is
    /// noted and left off, and a skill entry is placed as before.
    #[cfg(feature = "dev")]
    #[test]
    fn q1803_replay_item_entries_go_on_the_bar_as_the_restore_puts_them()
    -> Result<(), Box<dyn std::error::Error>> {
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        assert!(skills.push_row(RowInput::new(()).with("id", 1u32).with("name", "skills.fixture")));
        let tables = BTreeMap::from([(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
        )]);
        let catalog = Catalog::new("en")?;
        let files = MemorySource::new().with(
            MANIFEST_ID,
            "name='hotkey-replay'\nversion='1.0.0'\nprofile_api='3.0'",
        );
        let profile = Profile::load(&files, &profile_schema()?, &definitions)?;
        let mut rows = items_ui::Rows::from_profile(&profile);
        rows.count_rules = vec![items_ui::CountRule {
            when: String::new(),
            show: items_ui::CountDisplay::Count,
            windows: Vec::new(),
            roles: Vec::new(),
            hide_at_most: None,
            opening: false,
        }];
        let mut options = items_ui::Options::from_profile(&profile);
        options.hotkey_count_mode = CountMode::First;
        assert_eq!(options.hotkey_item_mode, ItemMode::Item);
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
        // Bag places 0 and 3 hold item 70 (9,991 each); item 71 is only worn, item 72 nowhere.
        let mut copy = Copy::default();
        copy.areas.extend([(0, 2), (1, 4), (2, 96)]);
        for (serial, (place, item, count)) in [((1, 3), 70, 9991), ((1, 0), 70, 9991), ((0, 1), 71, 1)]
            .into_iter()
            .enumerate()
        {
            copy.slots.insert(
                place,
                ItemInst {
                    serial: serial as u64 + 1,
                    item,
                    count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        let mut hotkey = Hotkey::new(10, &profile, &rows);
        let notes = hotkey
            .setup_replay(
                &copy,
                &data,
                Some(2),
                [
                    (2, 1, ReplayKey::Item(70)),
                    (2, 2, ReplayKey::Item(71)),
                    (2, 3, ReplayKey::Item(72)),
                    (2, 4, ReplayKey::Skill(1)),
                ]
                .into_iter(),
                std::iter::empty(),
            )
            .map_err(|error| error.to_string())?;
        assert_eq!(
            notes,
            [
                "hotkey page 2 slot 2: item 71 is not in the bag; left off (Q-1803)",
                "hotkey page 2 slot 3: item 72 is not in the bag; left off (Q-1803)",
            ]
        );
        let layout = hotkey.slot_layout();
        let placed: Vec<_> = hotkey
            .references
            .iter()
            .filter(|((at, ..), _)| *at == layout)
            .map(|(&(_, page, slot), &reference)| {
                (
                    page,
                    slot,
                    reference.source(),
                    hotkey.count(&copy, &data, reference),
                )
            })
            .collect();
        assert_eq!(
            placed,
            [(1, 0, Some(70), Some(9991)), (1, 3, None, None)],
            "the item slot shows the first bag place's count; the skill slot is placed as before"
        );
        assert_eq!(hotkey.page, 1);
        Ok(())
    }

    // IWN-091: an item slot, and an item-skill slot counting the skill's item, keep their counts in both modes.
    #[test]
    fn q1756_iwn_091_item_slot_count_is_unchanged_in_both_modes() -> Result<(), Box<dyn std::error::Error>> {
        for reference in [Reference::Item(70), Reference::ItemSkill { skill: 1, source: 70 }] {
            assert_eq!(
                q1756_count(CountMode::First, reference)?,
                Some(9991),
                "first: the first bag place for {reference:?}"
            );
            assert_eq!(
                q1756_count(CountMode::Total, reference)?,
                Some(19982),
                "total: the non-worn places for {reference:?}"
            );
        }
        Ok(())
    }

    /// Each slot area's UIS-040 tooltip text and colour, and the name text.
    type SlotTooltips = (Vec<(Option<String>, Option<u32>)>, String);

    /// A two-slot bar (slot 0 with a name text, slot 1 without) under `hotkeys.slot_tooltip = mode`: one refresh
    /// with `references` in the slots and the cursor over slot 0, then one with both slots emptied. Each area
    /// starts with the authored tooltip "Authored" in 0xff00ff00.
    fn q2022_slot_tooltips(
        mode: &str,
        references: [Reference; 2],
    ) -> Result<[SlotTooltips; 2], Box<dyn std::error::Error>> {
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
id='slot_0'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children.children]]
id='slot_1'
kind='area'
area_kind='fixture'
rect=[40,0,70,30]
[[root.children.children]]
id='name_0'
kind='text'
font={role='ui',size=12}
colour=0xff445566
rect=[0,35,60,65]
"#;
        let layout = layout::read(LAYOUT.as_bytes())?;
        let registry = registry::read(b"[hotkeys]\nlayout='ui/test.cslayout'")?;
        let definitions = engine_tables()?;
        let mut skills = TableBuilder::new(definitions.get("skills").ok_or("missing skills schema")?);
        for (id, name) in [(1u32, "skills.fixture"), (2, "skills.potion")] {
            assert!(
                skills.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("name", name)
                        .with("description", format!("{name}.description").as_str())
                )
            );
        }
        let tables = BTreeMap::from([(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
        )]);
        let string_id = strings::asset_path("en", "skills")?;
        let skill_strings = strings::write(&strings::parse_source(
            "en",
            "skills",
            b"'skills.class.offer'='Change class?'\n'skills.fixture'='Test'\n\
              'skills.fixture.description'='Mends a little'\n'skills.potion'='Draught'\n\
              'skills.potion.description'='Restores mana'",
        )?)?;
        let mut catalog = Catalog::new("en")?;
        catalog.insert(&string_id, skill_strings.clone())?;
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='hotkey-slot-tooltip'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with(
                "profile/skills.toml",
                format!(
                    "[hotkeys]\nslot_tooltip='{mode}'\n[hotkeys.window]\n\
                     layouts=[{{group='active',slots=['slot_0','slot_1'],icons=[],counts=[],names=['name_0'],page='page'}}]"
                ),
            )
            .with(&string_id, skill_strings);
        let profile = Profile::load(&source, &profile_schema()?, &definitions)?;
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
        let mut ui = WindowManager::new(registry.clone(), [100, 100], Default::default())?;
        ui.insert_layout("ui/test.cslayout".into(), layout);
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
        let areas = ["slot_0", "slot_1"]
            .map(|id| tree.find(["active", id]).ok_or("missing slot area"))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let name = tree.find(["active", "name_0"]).ok_or("missing name text")?;
        for &area in &areas {
            let node = tree.node_mut(area).ok_or("missing slot area")?;
            node.tooltip = Some(TextValue::Literal("Authored".into()));
            node.tooltip_colour = Some(0xff00_ff00);
        }
        let core = Core::default();
        let mut hotkey = Hotkey::new(0, &profile, &rows);
        hotkey
            .references
            .extend([((0, 0, 0), references[0]), ((0, 0, 1), references[1])]);
        hotkey.hovered = Some((0, 0, 0));
        let mut shown = |hotkey: &mut Hotkey| -> Result<SlotTooltips, Box<dyn std::error::Error>> {
            hotkey.refresh(&core, &mut ui, &windows, &data);
            let tree = &ui.window(window).ok_or("missing hotkey tree")?.tree;
            let tooltips = areas
                .iter()
                .map(|&area| {
                    let node = tree.node(area)?;
                    let text = node.tooltip.as_ref().map(|text| match text {
                        TextValue::Literal(text) => text.clone(),
                        TextValue::Id(id) => format!("id:{id:?}"),
                    });
                    Some((text, node.tooltip_colour))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("missing slot area")?;
            let name = tree
                .node(name)
                .and_then(|node| node.text.clone())
                .unwrap_or_default();
            Ok((tooltips, name))
        };
        let filled = shown(&mut hotkey)?;
        hotkey.references.clear();
        let emptied = shown(&mut hotkey)?;
        Ok([filled, emptied])
    }

    fn authored() -> Vec<(Option<String>, Option<u32>)> {
        vec![(Some("Authored".into()), Some(0xff00_ff00)); 2]
    }

    // SKC-032: with the default `hotkeys.slot_tooltip = "none"`, a filled slot with a name text keeps its authored
    // tooltip and shows its name in the text; a slot without one shows the name (for an item's use-skill too) as
    // its tooltip in the area's own colour. Emptied slots get their authored tooltips back.
    #[test]
    fn skc_032_q2022_default_none_keeps_the_name_tooltips() -> Result<(), Box<dyn std::error::Error>> {
        let [filled, emptied] = q2022_slot_tooltips(
            "none",
            [Reference::Skill(1), Reference::ItemSkill { skill: 2, source: 70 }],
        )?;
        assert_eq!(
            filled,
            (
                vec![
                    (Some("Authored".into()), Some(0xff00_ff00)),
                    (Some("Draught".into()), Some(0xff00_ff00)),
                ],
                "Test".into()
            )
        );
        assert_eq!(emptied, (authored(), String::new()));
        Ok(())
    }

    // SKC-032 (Q-2022): with `hotkeys.slot_tooltip = "name_description"` a filled skill slot and an item's
    // use-skill slot both carry `[name] description` (the skill's) in `hotkeys.slot_tooltip_colour`, with or without
    // a name text, and the name text still shows. Emptied slots get their authored tooltips and colours back.
    #[test]
    fn skc_032_q2022_name_description_tooltip_in_the_colour() -> Result<(), Box<dyn std::error::Error>> {
        for references in [
            [Reference::Skill(1), Reference::ItemSkill { skill: 2, source: 70 }],
            [Reference::ItemSkill { skill: 1, source: 70 }, Reference::Skill(2)],
        ] {
            let [filled, emptied] = q2022_slot_tooltips("name_description", references)?;
            assert_eq!(
                filled,
                (
                    vec![
                        (Some("[Test] Mends a little".into()), Some(0xff80_80ff)),
                        (Some("[Draught] Restores mana".into()), Some(0xff80_80ff)),
                    ],
                    "Test".into()
                ),
                "{references:?}"
            );
            assert_eq!(emptied, (authored(), String::new()), "{references:?}");
        }
        Ok(())
    }
}
