//! Item window registration and control bindings, shared by the item UI.

pub(crate) mod checks;
pub mod core;
pub mod durability;
pub mod hotkey;
pub mod inventory;
pub mod loot;
pub mod moves;
pub mod npc;
pub mod preview;
pub(crate) mod request;
pub mod service;
pub mod status;

/// The role prefix of IWN-033 status warning boxes; the row index follows so each box closes on its own answer.
pub(crate) const STATUS_WARNING_BOX: &str = "iwn.status.warnings";
pub mod storage;
pub mod tooltip;
pub mod trade;

use std::collections::BTreeMap;

use cs_profile::engine::items_ui::layouts::{Bindings, Layouts};
use cs_ui::{
    NodeId,
    windows::{WindowId, WindowManager},
};

#[derive(Debug, Default)]
pub struct Windows {
    layouts: Option<Layouts>,
    windows: BTreeMap<String, Window>,
    familiar_service: Option<cs_profile::ProfileValue>,
}

#[derive(Debug, Default)]
struct Window {
    id: Option<WindowId>,
    asset: Option<String>,
    bindings: Bindings,
}

impl Windows {
    pub(crate) fn register(
        &mut self,
        ui: &mut WindowManager,
        layouts: Layouts,
        nation: u32,
        registry: &cs_formats::layout::registry::WindowRegistry,
    ) -> Vec<WindowId> {
        let mut created = Vec::new();
        self.windows.clear();
        for name in layouts.windows() {
            let was_registered = ui.named_window(name).is_some();
            let id = registry
                .contains_key(name)
                .then(|| ui.create(name, nation))
                .flatten();
            if let Some(id) = id.filter(|_| !was_registered) {
                created.push(id);
            }
            self.windows.insert(
                name.into(),
                Window {
                    id,
                    ..Window::default()
                },
            );
        }
        self.layouts = Some(layouts);
        self.rebind(ui);
        created
    }

    pub(crate) fn rebind(&mut self, ui: &WindowManager) {
        let Some(layouts) = &self.layouts else { return };
        for (name, window) in &mut self.windows {
            let asset = window.id.and_then(|id| {
                let window = ui.window(id)?;
                window.tree.root()?;
                window.layout_asset()
            });
            if asset == window.asset.as_deref() {
                continue;
            }
            window.asset = asset.map(str::to_owned);
            window.bindings = asset
                .and_then(|id| ui.layout(id))
                .map_or_else(Bindings::default, |layout| layouts.resolve(name, &layout.root));
        }
    }

    pub fn id(&self, name: &str) -> Option<WindowId> {
        let window = self.windows.get(name)?;
        window.asset.as_ref()?;
        window.id
    }

    pub fn bindings(&self, name: &str) -> Option<&Bindings> {
        self.id(name)?;
        Some(&self.windows.get(name)?.bindings)
    }

    pub fn node(&self, ui: &WindowManager, name: &str, path: &[usize]) -> Option<NodeId> {
        let tree = &ui.window(self.id(name)?)?.tree;
        path.iter().try_fold(tree.root()?, |parent, &child| {
            tree.node(parent)?.children().get(child).copied()
        })
    }

    pub(crate) fn hand_cells<'a>(
        &'a self,
        ui: &'a WindowManager,
    ) -> impl Fn(&str, cs_profile::engine::items_ui::CellRole) -> Option<NodeId> + 'a {
        move |window, role| {
            let cell = self
                .bindings(window)?
                .cells
                .iter()
                .find(|cell| cell.role == role)?;
            self.node(ui, window, &cell.control)
        }
    }

    pub(crate) fn configure_familiar_service(&mut self, profile: &cs_profile::Profile) {
        self.familiar_service = crate::m13::familiars::service_controls(profile);
    }

    pub(crate) fn mapped_familiar_service(&self) -> bool {
        self.familiar_service.is_some()
    }

    pub fn control(&self, ui: &WindowManager, window: &str, role: &str) -> Option<NodeId> {
        if window == "familiar_service"
            && let Some(value) = &self.familiar_service
        {
            return crate::m13::familiars::service_control(value, &ui.window(self.id(window)?)?.tree, role);
        }
        let path = self.bindings(window)?.controls.get(role)?.first()?;
        self.node(ui, window, path)
    }

    pub fn set_text(&self, ui: &mut WindowManager, window: &str, role: &str, value: String) {
        if let Some(id) = self.control(ui, window, role)
            && let Some(window) = self.id(window).and_then(|id| ui.window_mut(id))
            && let Some(node) = window.tree.node_mut(id)
        {
            node.text = Some(value);
        }
    }

    pub fn missing(&self) -> impl Iterator<Item = (&str, &str)> {
        self.windows.iter().flat_map(|(name, window)| {
            let empty = window.asset.is_none();
            std::iter::once((name.as_str(), "")).filter(move |_| empty).chain(
                window
                    .bindings
                    .missing
                    .iter()
                    .map(|control| (name.as_str(), control.as_str())),
            )
        })
    }
}

#[cfg(test)]
mod tests;

/// Item state for one world session.
#[derive(Debug)]
pub(crate) struct ItemUi {
    pub core: core::Core,
    pub(crate) familiars: crate::m13::familiars::Familiars,
    pub(crate) merchants: crate::m13::Merchants,
    pub(crate) retired_m13: std::collections::VecDeque<u16>,
    pub(crate) confirmation: Option<ConfirmChild>,
    pub inventory: inventory::Inventory,
    pub trade: trade::Trade,
    pub npc_windows: npc::interaction::NpcWindows,
    pub player: core::Player,
    pub rows: cs_profile::engine::items_ui::Rows,
    pub service: service::Service,
    pub hotkey: hotkey::Hotkey,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ConfirmChild {
    pub role: &'static str,
    pub window: WindowId,
    pub owner: WindowId,
    pub yes: NodeId,
    pub no: NodeId,
}

impl ItemUi {
    pub fn new(profile: &cs_profile::Profile, character: &crate::session::messages::CharState) -> Self {
        let rows = cs_profile::engine::items_ui::Rows::from_profile(profile);
        let hotkey = hotkey::Hotkey::new(character.mp, profile, &rows);
        Self {
            core: core::Core::default(),
            familiars: Default::default(),
            merchants: crate::m13::Merchants::new(profile),
            retired_m13: Default::default(),
            confirmation: None,
            inventory: inventory::Inventory::default(),
            trade: trade::Trade::default(),
            npc_windows: npc::interaction::NpcWindows::default(),
            player: core::Player {
                level: character.level,
                race: character.race,
                class: character.class,
                nation: character.nation,
                hp: character.hp,
                stats: character.stats.iter().map(|stat| (stat.id, stat.value)).collect(),
                ..core::Player::default()
            },
            rows,
            service: service::Service::default(),
            hotkey,
        }
    }
}

impl ItemUi {
    pub fn draw_window(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &core::Data<'_>,
        controls: &mut cs_ui::controls::Controls,
        tree: &cs_ui::tree::UiTree,
        list: &mut cs_ui::draw::UiDrawList,
    ) -> Result<(), cs_ui::text::TextError> {
        use cs_ui::{
            UiBehaviour,
            draw::{UiFilter, UiQuad, UiTexture},
        };
        let Some(root) = tree.root() else { return Ok(()) };
        let owns = |name| {
            windows.id(name).is_some_and(|id| {
                ui.window(id)
                    .is_some_and(|window| window.tree.root() == Some(root))
            })
        };
        let inventory = owns(inventory::NAME);
        if self
            .service
            .window()
            .and_then(|id| ui.window(id))
            .is_some_and(|window| window.tree.root() == Some(root))
        {
            self.service.draw(&self.core, ui, windows, data, controls, list)?;
        } else if owns(hotkey::NAME) {
            self.hotkey.draw(&self.core, ui, windows, data, controls, list)?;
        } else if inventory || owns(trade::NAME) {
            let cells = if inventory {
                self.inventory.cells(ui, windows, data, &self.core)
            } else {
                trade::Trade::cells(ui, windows, data, &self.core)
            };
            let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
            let model = inventory
                .then(|| self.inventory.preview_control(ui, windows))
                .flatten();
            // IWN-023: the model shows exactly in `area_char`, drawn at that control's place in the layout's
            // drawing order (LAY-002), so layout controls after it (slot frames) draw over it.
            let model = model.map(|(node, rect)| {
                let quad = UiQuad {
                    texture: UiTexture::MappedAsset {
                        id: preview::TEXTURE.into(),
                        angle: 0.0,
                    },
                    rect: rect.map(|n| n as f32),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    colour: 0xffffffff,
                    filter: UiFilter::Linear,
                };
                (node, quad)
            });
            preview::draw_with_model(controls, tree, (root, &counts), model, list)?;
            for cell in &cells {
                self.core.draw_cell(ui, data, cell, list);
            }
            for count in counts.into_iter().filter(|count| tree.is_visible(*count)) {
                controls.draw_control_tree(tree, count, &[], list)?;
            }
        } else if let Some(name) = [npc::SHOP, storage::NAME, loot::NAME]
            .into_iter()
            .find(|name| owns(name))
        {
            let cells = self.npc_windows.npc_cells(&self.core, ui, windows, data, name);
            let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
            controls.draw_control_tree(tree, root, &counts, list)?;
            for cell in &cells {
                self.core.draw_cell(ui, data, cell, list);
            }
            for count in counts.into_iter().filter(|count| tree.is_visible(*count)) {
                controls.draw_control_tree(tree, count, &[], list)?;
            }
        } else {
            controls.draw_tree(tree, list);
            if owns("count_dialog")
                && let Some(count) = &self.core.count
                && count.icon.is_none()
                && windows.id(trade::NAME) == Some(count.owner)
                && let Some(icon) = data
                    .options
                    .trade_money_icon_item
                    .and_then(|item| data.item(item))
                    .and_then(|item| item.get("icon")?.as_asset().map(str::to_owned))
                && let Some(node) = windows
                    .control(ui, "count_dialog", "area_trade_icon")
                    .filter(|&node| tree.is_visible(node))
                    .and_then(|node| tree.node(node))
            {
                list.quads.push(cs_ui::draw::UiQuad {
                    rect: node.rect.map(|n| n as f32),
                    uv: data.options.icon_uv,
                    texture: cs_ui::draw::UiTexture::MappedAsset { id: icon, angle: 0.0 },
                    colour: u32::MAX,
                    filter: cs_ui::draw::UiFilter::Point,
                });
            }
        }
        Ok(())
    }
}
