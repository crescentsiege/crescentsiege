//! Loot selection and one-at-a-time take requests.

use cs_formats::strings::format::Value as Format;
use cs_profile::engine::items_ui::CellRole;
use cs_ui::{NodeId, UiFrame, windows::WindowManager};

use crate::session::messages::{ClientMessage, EntityId, ItemCode, ItemInst, ServerMessage};

use super::{
    Windows,
    core::{self, Cell, Core, Data, Source},
    inventory::{Effect, cell_at},
    npc::controls,
};

pub(super) const NAME: &str = "loot";

#[derive(Debug, Default)]
pub struct Loot {
    selected: Option<EntityId>,
    opened: bool,
    money_layout: MoneyLayout,
    pressed: Option<(NodeId, Option<u8>)>,
    take_all: bool,
    pending: Option<Take>,
}

#[derive(Debug, Default)]
enum MoneyLayout {
    #[default]
    Text,
    Cell(Option<u32>),
}

impl MoneyLayout {
    fn at_open(
        icon: Option<u32>,
        money: u64,
        highest_index: Option<u8>,
        cells: usize,
        has_zero: bool,
    ) -> Self {
        match icon {
            Some(icon)
                if money > 0
                    && has_zero
                    && highest_index.map_or(0, |index| usize::from(index) + 1) < cells =>
            {
                Self::Cell(Some(icon))
            }
            _ => Self::Text,
        }
    }

    fn source(&self, cell: u16) -> Option<Source> {
        match (self, cell) {
            (Self::Cell(icon), 0) => icon.map(Source::LootMoney),
            (Self::Cell(_), index) => u8::try_from(index - 1).ok().map(Source::Loot),
            (Self::Text, index) => u8::try_from(index).ok().map(Source::Loot),
        }
    }
}

#[derive(Debug)]
struct Take {
    seq: u16,
    index: Option<u8>,
    ok: bool,
    expires: f64,
    item: u32,
    sound: Option<String>,
}

impl Loot {
    pub(crate) fn select(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        bundle: EntityId,
    ) {
        if self.selected != Some(bundle) {
            self.close(core, ui, windows);
            self.selected = Some(bundle);
        }
    }

    pub(crate) fn accepts(&self, message: &ServerMessage) -> bool {
        !matches!(message, ServerMessage::LootContents { bundle, .. } if self.selected != Some(*bundle))
    }

    pub(crate) fn close(&mut self, core: &mut Core, ui: &mut WindowManager, windows: &Windows) {
        *self = Self::default();
        core.clear_loot();
        if let Some(id) = windows.id(NAME) {
            controls::close(core, ui, id, false);
        }
    }

    pub(super) fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &ServerMessage,
        (own_name, title_colour): (Option<&str>, Option<u32>),
    ) {
        match message {
            ServerMessage::LootContents {
                bundle,
                money,
                entries,
            } if self.selected == Some(*bundle) && !self.opened => {
                let Some(id) = windows.id(NAME) else { return };
                let cells = self.cells(ui, windows);
                self.money_layout = MoneyLayout::at_open(
                    data.options.loot_money_icon_item,
                    *money,
                    entries.iter().map(|entry| entry.index).max(),
                    cells.len(),
                    cells.iter().any(|cell| cell.source == Source::Loot(0)),
                );
                self.opened = true;
                ui.show(id, false);
                if let Some(window) = ui.window(id) {
                    let [left, top, right, bottom] = window.rect();
                    let viewport = ui.viewport().map(|side| side as i32);
                    let [width, height] = viewport;
                    let origin = core
                        .cursor
                        .filter(|point| {
                            point.x >= 0.0
                                && point.x < f64::from(width)
                                && point.y >= 0.0
                                && point.y < f64::from(height)
                        })
                        .map_or([width / 2, height / 2], |point| [point.x as i32, point.y as i32]);
                    let [x, y] = origin;
                    let [dx, dy] = data.options.loot_offset.map(|offset| ui.scale().pixels(offset));
                    ui.move_to(
                        id,
                        [
                            x.saturating_add(dx).clamp(0, (width - (right - left)).max(0)),
                            y.saturating_add(dy).clamp(0, (height - (bottom - top)).max(0)),
                        ],
                    );
                }
            }
            ServerMessage::LootContents { bundle, money: 0, .. }
                if self.selected == Some(*bundle) && matches!(self.money_layout, MoneyLayout::Cell(_)) =>
            {
                self.money_layout = MoneyLayout::Cell(None);
            }
            ServerMessage::LootClosed { bundle, .. } if self.selected == Some(*bundle) => {
                if let Some(take) = self.pending.take() {
                    // Both a final take and a refusal can close the bundle before ItemResult.
                    *self = Self {
                        pending: Some(take),
                        ..Self::default()
                    };
                    core.clear_loot();
                    if let Some(id) = windows.id(NAME) {
                        ui.hide(id);
                    }
                } else {
                    self.close(core, ui, windows);
                }
            }
            ServerMessage::ItemResult { seq, code, .. }
                if let Some(take) = self.pending.as_mut()
                    && take.seq == *seq =>
            {
                if *code == ItemCode::Ok {
                    take.ok = true;
                    core.sounds.extend(take.sound.take());
                } else {
                    self.take_all = false;
                    self.pending = None;
                }
            }
            ServerMessage::LootNotice {
                taker,
                receiver,
                item,
                count,
            } => {
                let local = own_name == Some(receiver.as_str());
                if *item == 0 && !local {
                    return;
                }
                let mut args = vec![
                    ("taker", Format::Text(taker)),
                    ("receiver", Format::Text(receiver)),
                    ("count", Format::UInt(*count)),
                ];
                let name = controls::item_name(data, *item);
                let text = if *item == 0 {
                    "items.loot.notice_money"
                } else {
                    args.push(("item", Format::Text(&name)));
                    "items.loot.notice"
                };
                // HUD-109 (Q-2401): the line's group follows the string it was made from.
                let line = (local && *item != 0)
                    .then(|| {
                        data.text("items.loot.self", &args)
                            .map(|line| ("items.loot.self", line))
                    })
                    .flatten()
                    .or_else(|| data.text(text, &args).map(|line| (text, line)));
                // Q-1912: an item's line may take its tooltip's title colour; money keeps the fixed colour.
                let fixed = data.integer("iwn.loot.notice_colour", u32::MAX);
                let colour = title_colour.filter(|_| *item != 0).unwrap_or(fixed);
                if let Some((id, line)) = line {
                    core.notice_from(id, line, colour);
                }
                if local {
                    let matching = self
                        .pending
                        .as_mut()
                        .filter(|take| take.item == *item && own_name == Some(taker.as_str()));
                    let sound = match matching {
                        Some(take) => take.sound.take(),
                        None if *item == 0 => data.money_sound(),
                        None => {
                            let entry = ItemInst {
                                item: *item,
                                count: u32::try_from(*count).unwrap_or(u32::MAX),
                                serial: 0,
                                state: 0,
                                durability: 0,
                                expires: None,
                                props: Vec::new(),
                            };
                            data.sound_for_item(ui, windows.id(NAME), NAME, &entry)
                        }
                    };
                    core.sounds.extend(sound);
                }
            }
            _ => {}
        }
    }

    pub(super) fn reconcile(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        now: f64,
    ) -> Option<Effect> {
        let id = windows.id(NAME);
        if self.opened && id.is_none_or(|id| !controls::showing(ui, id)) {
            self.close(core, ui, windows);
            return None;
        }
        if let Some(take) = &self.pending {
            let removed = core.copy.loot.as_ref().is_some_and(|loot| match take.index {
                Some(index) => !loot.entries.iter().any(|entry| entry.index == index),
                None => loot.money == 0,
            });
            if take.ok && (!self.take_all || removed) {
                self.pending = None;
            } else if now >= take.expires || (self.opened && !take.ok && !core.pending(take.seq)) {
                self.pending = None;
                self.take_all = false;
            }
        }
        if self.take_all && self.pending.is_none() {
            return self.next(core, ui, windows, data, now);
        }
        None
    }

    /// IWN-095: what loot cell `cell` shows in this opening: the money in cell 0 when it took a cell (empty once the
    /// money is taken), otherwise the entry of its index, shifted by one after a money cell.
    pub(crate) fn cell_source(&self, cell: u16) -> Option<Source> {
        self.money_layout.source(cell)
    }

    pub(super) fn cells(&self, ui: &WindowManager, windows: &Windows) -> Vec<Cell> {
        let Some(window) = windows.id(NAME) else {
            return Vec::new();
        };
        let Some(bindings) = windows.bindings(NAME) else {
            return Vec::new();
        };
        bindings
            .cells
            .iter()
            .filter_map(|cell| {
                if cell.role != CellRole::Loot {
                    return None;
                }
                Some(Cell {
                    window,
                    node: windows.node(ui, NAME, &cell.control)?,
                    count: cell.count.as_ref().and_then(|path| windows.node(ui, NAME, path)),
                    role: cell.role,
                    source: self.cell_source(cell.index).unwrap_or(Source::EmptyLoot),
                })
            })
            .collect()
    }

    pub(super) fn refresh(&self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(loot) = &core.copy.loot else { return };
        let money = if loot.money > 0 && matches!(self.money_layout, MoneyLayout::Text) {
            data.money(loot.money)
        } else {
            String::new()
        };
        windows.set_text(ui, NAME, "text_money", money);
        for cell in self.cells(ui, windows) {
            core.refresh_cell(ui, data, &cell);
        }
    }

    pub(super) fn input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
        now: f64,
    ) -> Option<Effect> {
        let id = windows.id(NAME).filter(|id| self.opened && !core.locked(*id))?;
        if controls::clicked(frame, windows.control(ui, NAME, "btn_close")) {
            self.close(core, ui, windows);
            return None;
        }
        if self.pending.is_some() {
            return None;
        }
        if controls::clicked(frame, windows.control(ui, NAME, "btn_take_all")) {
            self.take_all = true;
            return self.next(core, ui, windows, data, now);
        }
        let loot = core.copy.loot.as_ref()?;
        let picked = frame.input.cursor.and_then(|point| {
            if core::window_at(ui, point, |_| true) != Some(id) {
                return None;
            }
            if let Some(node) = windows.control(ui, NAME, "text_money").filter(|&node| {
                ui.window(id).is_some_and(|window| {
                    window.tree.is_visible(node)
                        && window
                            .tree
                            .node(node)
                            .is_some_and(|node| node.icon_hit_test(point))
                })
            }) && loot.money > 0
                && matches!(self.money_layout, MoneyLayout::Text)
            {
                return Some((node, None));
            }
            let cell = cell_at(ui, &self.cells(ui, windows), point)?;
            match cell.source {
                Source::Loot(index) if core.item(cell.source).is_some() => Some((cell.node, Some(index))),
                Source::LootMoney(_) if loot.money > 0 => Some((cell.node, None)),
                _ => None,
            }
        });
        if frame.input.left.press {
            self.pressed = picked;
        }
        if frame.input.left.release {
            let was_pressed = self.pressed.take();
            if let Some((_, index)) = picked.filter(|_| was_pressed == picked && !frame.input.left.double) {
                return self.take(core, ui, windows, data, now, index);
            }
        }
        None
    }

    fn next(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        now: f64,
    ) -> Option<Effect> {
        let id = windows
            .id(NAME)
            .filter(|id| controls::showing(ui, *id) && !core.locked(*id))?;
        let loot = core.copy.loot.as_ref()?;
        let index = if loot.money > 0 {
            None
        } else if let Some(index) = loot.entries.iter().map(|entry| entry.index).min() {
            Some(index)
        } else {
            self.take_all = false;
            return None;
        };
        let result = self.take(core, ui, windows, data, now, index);
        if result.is_none() {
            self.take_all = false;
        }
        debug_assert_eq!(windows.id(NAME), Some(id));
        result
    }

    fn take(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        now: f64,
        index: Option<u8>,
    ) -> Option<Effect> {
        let id = windows.id(NAME)?;
        let bundle = self.selected?;
        if !controls::ready(core, data) {
            return None;
        }
        let seq = core.sequence();
        let item = index.and_then(|index| core.item(Source::Loot(index)));
        let sound = match index {
            Some(_) => item
                .as_ref()
                .and_then(|item| data.sound_for_item(ui, Some(id), NAME, item)),
            None => data.money_sound(),
        };
        self.pending = Some(Take {
            seq,
            index,
            ok: false,
            item: item.map_or(0, |item| item.item),
            sound,
            expires: now + data.profile.float("iwn.reply_timeout").unwrap_or(10.0),
        });
        Some(Effect::WindowRequest {
            message: ClientMessage::LootTake { seq, bundle, index },
            windows: vec![id],
            seq,
            // The result and the local loot notice share the pending take's sound.
            sound: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::messages::LootCloseReason;
    use cs_formats::{
        layout::{self, registry},
        strings::Catalog,
        table::{NoResolver, RowInput, Table, TableBuilder},
    };
    use cs_profile::{
        MemorySource, Profile,
        engine::{
            engine_tables,
            items_ui::{Options, Rows},
            profile_schema,
        },
    };

    #[test]
    fn t_iwn_12_take_sound_waits_for_ok_even_when_bundle_closes_first() {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='loot-fixture'\nversion='1.0.0'\nprofile_api='3.0'",
            )
            .with(
                "profile/ui/items.toml",
                "[iwn]\nsound_money=2\nsounds=[{when='number = 7',sound=1}]",
            )
            .with(
                "strings/en/items.toml",
                "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
            );
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut sounds = TableBuilder::new(tables.get("sound").unwrap());
        for (id, asset) in [(1u32, "audio/take.flac"), (2u32, "audio/coins.flac")] {
            assert!(
                sounds.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("asset", asset)
                        .with("kind", "ui")
                        .with("max_instances", 0u8)
                )
            );
        }
        let tables = [(
            "sound".into(),
            Table::from_bytes(sounds.finish(&NoResolver).unwrap().bytes()).unwrap(),
        )]
        .into();
        let data = Data {
            profile: &profile,
            item_profile: None,
            tables: &tables,
            catalog: &Catalog::new("en").unwrap(),
            language: "en",
            player: &core::Player {
                hp: 1,
                ..Default::default()
            },
            rows: &Rows::from_profile(&profile),
            options: &Options::from_profile(&profile),
        };
        let asset = "ui/loot-fixture.cslayout";
        let registry = registry::read(format!("[loot]\nplace='file'\nlayout={asset:?}").as_bytes()).unwrap();
        let mut ui = WindowManager::new(registry, [800, 600], Default::default()).unwrap();
        let layout = layout::read(
            b"format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,180,140]\nsounds={click='audio/click.flac'}",
        )
        .unwrap();
        ui.insert_layout(
            asset.into(),
            layout::read(layout::write(&layout).unwrap().as_bytes()).unwrap(),
        );
        let id = ui.create(NAME, 1).unwrap();
        let mut windows = Windows::default();
        windows.windows.insert(
            NAME.into(),
            super::super::Window {
                id: Some(id),
                asset: Some(asset.into()),
                ..Default::default()
            },
        );

        for (index, item, reason, code, expected) in [
            (Some(0), 7, None, ItemCode::Failed, None),
            (Some(0), 7, Some(LootCloseReason::Gone), ItemCode::Stale, None),
            (
                Some(0),
                7,
                Some(LootCloseReason::NotAllowed),
                ItemCode::NotAllowed,
                None,
            ),
            (Some(0), 7, Some(LootCloseReason::TooFar), ItemCode::TooFar, None),
            (
                Some(0),
                7,
                Some(LootCloseReason::Empty),
                ItemCode::Ok,
                Some("audio/take.flac"),
            ),
            (
                Some(0),
                8,
                Some(LootCloseReason::Empty),
                ItemCode::Ok,
                Some("audio/click.flac"),
            ),
            (
                None,
                0,
                Some(LootCloseReason::Empty),
                ItemCode::Ok,
                Some("audio/coins.flac"),
            ),
        ] {
            let mut loot = Loot::default();
            let mut core = Core::default();
            loot.select(&mut core, &mut ui, &windows, 4);
            let contents = ServerMessage::LootContents {
                bundle: 4,
                money: if index.is_none() { 12 } else { 0 },
                entries: index
                    .into_iter()
                    .map(|index| crate::session::messages::LootEntry {
                        index,
                        item,
                        count: 1,
                    })
                    .collect(),
            };
            core.observe(&mut ui, &data, &contents, None);
            loot.observe(&mut core, &mut ui, &windows, &data, &contents, (None, None));
            assert!(controls::showing(&ui, id));
            loot.take_all = true;
            let Some(Effect::WindowRequest {
                seq,
                windows: locked,
                sound,
                ..
            }) = loot.take(&mut core, &ui, &windows, &data, 0.0, index)
            else {
                panic!("expected a loot take")
            };
            core.lock(&mut ui, seq, locked, 10.0, Default::default(), sound);
            if let Some(reason) = reason {
                let close = ServerMessage::LootClosed { bundle: 4, reason };
                core.observe(&mut ui, &data, &close, None);
                loot.observe(&mut core, &mut ui, &windows, &data, &close, (None, None));
                assert!(!controls::showing(&ui, id));
                assert!(core.copy.loot.is_none());
                assert!(!loot.take_all);
            }
            assert!(core.locked(id));
            assert!(
                loot.reconcile(&mut core, &mut ui, &windows, &data, 0.25)
                    .is_none()
            );
            assert!(core.sounds.is_empty());
            let reply = ServerMessage::ItemResult {
                seq,
                code,
                detail: None,
            };
            core.observe(&mut ui, &data, &reply, None);
            loot.observe(
                &mut core,
                &mut ui,
                &windows,
                &data,
                &reply,
                (Some("Player"), None),
            );
            assert!(!core.locked(id));
            assert!(core.sounds.iter().map(String::as_str).eq(expected));
            if code == ItemCode::Ok {
                loot.observe(
                    &mut core,
                    &mut ui,
                    &windows,
                    &data,
                    &ServerMessage::LootNotice {
                        taker: "Player".into(),
                        receiver: "Player".into(),
                        item,
                        count: 1,
                    },
                    (Some("Player"), None),
                );
                assert!(core.sounds.iter().map(String::as_str).eq(expected));
            }
            assert!(loot.reconcile(&mut core, &mut ui, &windows, &data, 0.5).is_none());
            assert!(loot.pending.is_none());
        }
    }

    #[test]
    fn t_iwn_12_take_and_local_notice_share_one_sound() {
        use crate::items::core::Player;
        use cs_profile::{Profile, engine};
        let profile = Profile::defaults(
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        );
        let options = engine::items_ui::Options::from_profile(&profile);
        let data = Data {
            profile: &profile,
            options: &options,
            item_profile: None,
            tables: &Default::default(),
            catalog: &cs_formats::strings::Catalog::new("en").unwrap(),
            language: "en",
            player: &Player::default(),
            rows: &engine::items_ui::Rows::from_profile(&profile),
        };
        let mut ui = WindowManager::new(Default::default(), [800, 600], Default::default()).unwrap();
        let windows = Windows::default();
        for (item, asset) in [(0, "audio/coins.ogg"), (123, "audio/item.ogg")] {
            let result = ServerMessage::ItemResult {
                seq: 2,
                code: ItemCode::Ok,
                detail: None,
            };
            let notice = ServerMessage::LootNotice {
                taker: "Player".into(),
                receiver: "Player".into(),
                item,
                count: 3,
            };
            for messages in [vec![&result], vec![&result, &notice], vec![&notice, &result]] {
                let mut loot = Loot {
                    pending: Some(Take {
                        seq: 2,
                        index: (item != 0).then_some(0),
                        item,
                        ok: false,
                        sound: Some(asset.into()),
                        expires: 10.0,
                    }),
                    ..Default::default()
                };
                let mut core = Core::default();
                for message in messages {
                    loot.observe(
                        &mut core,
                        &mut ui,
                        &windows,
                        &data,
                        message,
                        (Some("Player"), None),
                    );
                }
                assert_eq!(core.sounds, [asset]);
            }
        }
    }

    #[test]
    fn money_reserves_cell_zero_only_if_it_fits_at_open() {
        let layout = MoneyLayout::at_open(Some(123), 500, Some(2), 4, true);
        assert_eq!(layout.source(0), Some(Source::LootMoney(123)));
        assert_eq!(layout.source(3), Some(Source::Loot(2)));

        let emptied = MoneyLayout::Cell(None);
        assert_eq!(emptied.source(0), None);
        assert_eq!(emptied.source(3), Some(Source::Loot(2)));

        for layout in [
            MoneyLayout::at_open(Some(123), 0, Some(2), 4, true),
            MoneyLayout::at_open(Some(123), 500, Some(2), 3, true),
            MoneyLayout::at_open(Some(123), 500, Some(2), 4, false),
            MoneyLayout::at_open(None, 500, Some(2), 4, true),
        ] {
            assert_eq!(layout.source(0), Some(Source::Loot(0)));
            assert_eq!(layout.source(2), Some(Source::Loot(2)));
        }
    }
}
