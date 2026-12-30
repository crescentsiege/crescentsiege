//! Cloak offers, grid previews and the tint picker.

use std::collections::BTreeMap;

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::format::Value,
    table::Value as Column,
};
use cs_profile::{
    ProfileValue,
    engine::{
        front::{MessageBehaviour, MessageStyle},
        hud::{Action, ActionArgument},
    },
};
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    controls::ControlState,
    draw::{UiFilter, UiQuad, UiTexture},
    input::NamedKey,
    tree::UiTree,
    windows::WindowId,
};
use cs_world::items::outfit::{BackOverride, CloakMaterial};

use super::{FrontRuntime, dialogs::key};
use crate::{
    front::roles::PostedBox,
    m10::{field, profile_str},
    m12::{Lookup, indexed},
    session::{
        messages::{EntityId, ServerMessage},
        war::{ClientMessage, CloakOffer, WkcCode},
    },
};

use crate::items::preview::{AreaModel, CLOAK_TEXTURE, turn_preview};
const SHOP: &str = "cloak_shop";
const PALETTE: &str = "cloak_palette";
const APPROVAL: &str = "wkc.cloak.buy";

/// WKC-108A (Q-2422): the red, green and blue entries of `cloak_palette`.
const PALETTE_ENTRIES: [&str; 3] = ["edit_r", "edit_g", "edit_b"];

/// WKC-108A (Q-2422): an entry's colour component: its digits, more than 255 as 255, empty (or no number) as 0.
fn palette_component(text: &str) -> u8 {
    text.parse::<u32>()
        .map_or(0, |value| u8::try_from(value.min(255)).unwrap_or(u8::MAX))
}

/// The tree's nodes in drawing order, back to front (UIS-021 asks them in the reverse order).
fn drawing_order(tree: &UiTree) -> Vec<NodeId> {
    let mut order = Vec::new();
    let mut pending: Vec<NodeId> = tree.root().into_iter().collect();
    while let Some(id) = pending.pop() {
        order.push(id);
        if let Some(node) = tree.node(id) {
            pending.extend(node.children().iter().rev().copied());
        }
    }
    order
}

/// Whether two rectangles share any area.
fn overlaps([l, t, r, b]: Rect, [other_l, other_t, other_r, other_b]: Rect) -> bool {
    l < other_r && other_l < r && t < other_b && other_t < b
}

#[derive(Default)]
pub(super) struct Cloaks {
    offers: Vec<Design>,
    tint_points: Option<u64>,
    colour: u32,
    swatch: Option<usize>,
    page: usize,
    /// WKC-110 (Q-2499): the page of the pattern cells, while `btn_pattern_prev` and `btn_pattern_next` are bound.
    pattern_page: usize,
    current: Option<Design>,
    current_colour: u32,
    selection: Selection,
    /// WKC-110 (Q-2147): a pattern pressed while the current cloak stays selected; the model wears this row.
    preview: Option<usize>,
    angle: f32,
    grid: Grid,
    approval: Option<Purchase>,
}

#[derive(Clone)]
struct Design {
    offer: CloakOffer,
    model: u32,
    base: Option<String>,
    pattern: Option<String>,
    label: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Selection {
    #[default]
    None,
    Current,
    Offer(usize),
}

#[derive(Default)]
struct Grid {
    bases: Vec<Option<String>>,
    patterns: Vec<Option<String>>,
    pairs: BTreeMap<(usize, usize), usize>,
    base: Option<usize>,
    pattern: Option<usize>,
    flip: Option<Flip>,
}

#[derive(Clone, Copy)]
struct Flip {
    started: f64,
    previous: Option<usize>,
}

struct Purchase {
    npc: EntityId,
    /// `None` for the empty current cell (WKC-110, Q-2148): Yes sends nothing.
    cloak: Option<u16>,
    colour: u32,
}

impl Grid {
    fn new(offers: &[Design]) -> Self {
        let mut grid = Self::default();
        for (choice, design) in offers.iter().enumerate() {
            let base = position_or_add(&mut grid.bases, &design.base);
            let pattern = position_or_add(&mut grid.patterns, &design.pattern);
            grid.pairs.entry((base, pattern)).or_insert(choice);
        }
        grid
    }

    fn offer(&self, base: Option<usize>, pattern: usize) -> Option<usize> {
        self.pairs.get(&(base?, pattern)).copied()
    }
}

fn position_or_add(images: &mut Vec<Option<String>>, texture: &Option<String>) -> usize {
    if let Some(index) = images.iter().position(|found| found == texture) {
        return index;
    }
    let index = images.len();
    images.push(texture.clone());
    index
}

impl FrontRuntime {
    pub(super) fn observe_cloaks(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::CloakList {
                npc,
                cloaks,
                tint_points,
            } => {
                self.close_box(APPROVAL);
                self.war_dismiss(SHOP);
                self.war_hide(PALETTE);
                let mut offers: Vec<_> = cloaks
                    .iter()
                    .filter_map(|offer| self.cloak_design(*offer))
                    .collect();
                if self.cloak_grid() {
                    offers.sort_by_key(|design| design.offer.cloak);
                }
                self.war.cloaks = Cloaks {
                    offers,
                    tint_points: *tint_points,
                    ..Cloaks::default()
                };
                self.war_show("cloak_list", Some(*npc));
            }
            ServerMessage::CloakResult { code, .. } => {
                self.war_reply("CloakResult", "");
                self.war_result("CloakResult", None, *code);
                self.close_cloak_shop();
            }
            ServerMessage::ZoneChange { .. } => {
                self.close_box(APPROVAL);
                self.war.cloaks = Cloaks::default();
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: crate::session::messages::NpcWindow::War,
                ..
            } if self
                .war
                .cloaks
                .approval
                .as_ref()
                .is_some_and(|purchase| purchase.npc == *npc) =>
            {
                self.close_cloak_shop();
            }
            _ => {}
        }
    }

    fn cloak_grid(&self) -> bool {
        self.content.profile.str("wkc.cloak.mode") == Some("grid")
    }

    /// WKC-108 (Q-2149): a colour can be chosen in mode `grid` always, in mode `rows` when `CloakList` has
    /// `tint_points`.
    fn cloak_tintable(&self) -> bool {
        self.cloak_grid() || self.war.cloaks.tint_points.is_some()
    }

    fn cloak_design(&self, offer: CloakOffer) -> Option<Design> {
        let design = self
            .content
            .tables
            .get("clan_cloaks")?
            .get(u32::from(offer.cloak))?;
        let model = match design.get("plug_model")? {
            Column::UInt(model) => u32::try_from(model).ok()?,
            _ => return None,
        };
        let texture = |key| match design.get(key) {
            Some(Column::Asset(id)) => Some(id.to_owned()),
            _ => None,
        };
        let label = match design.get("label") {
            Some(Column::Text(id)) => self.war_text(id, &[]),
            _ => String::new(),
        };
        Some(Design {
            offer,
            model,
            base: texture("texture"),
            pattern: texture("blend_texture"),
            label,
        })
    }

    fn cloak_rows(&self, controls: &[&str]) -> Vec<Vec<String>> {
        let Some(window) = self.war_window(SHOP).and_then(|id| self.ui.windows.window(id)) else {
            return Vec::new();
        };
        let binding_tree = crate::hud::windows::BindingTree(&window.tree);
        let Some(lookup) = Lookup::new(&binding_tree, &self.content.profile, SHOP) else {
            return Vec::new();
        };
        (0..=u8::MAX)
            .map(|n| {
                controls
                    .iter()
                    .map(|path| indexed(path, n, lookup.padded()))
                    .collect::<Vec<_>>()
            })
            .filter(|paths| {
                paths
                    .first()
                    .is_some_and(|path| self.war_control(SHOP, path).is_some())
            })
            .collect()
    }

    fn cloak_swatches(&self) -> Vec<(String, u32)> {
        let Some(window) = self.war_window(SHOP).and_then(|id| self.ui.windows.window(id)) else {
            return Vec::new();
        };
        let binding_tree = crate::hud::windows::BindingTree(&window.tree);
        let Some(lookup) = Lookup::new(&binding_tree, &self.content.profile, SHOP) else {
            return Vec::new();
        };
        self.content
            .profile
            .list("clans.cloak_palette")
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter_map(|(index, colour)| {
                let ProfileValue::Int(colour) = colour else {
                    return None;
                };
                Some((
                    indexed("btn_colour{n}", index, lookup.padded()),
                    *colour as u32 & 0x00ff_ffff,
                ))
            })
            .collect()
    }

    fn own_clan_for_cloaks(&self) -> Option<&cs_world::entities::SocialClan> {
        self.world_entities()?
            .own_entity()?
            .social
            .as_ref()?
            .clan
            .as_ref()
    }

    fn open_cloak_shop(&mut self, npc: EntityId) {
        if !self.war_show(SHOP, Some(npc)) {
            return;
        }
        self.war_hide("cloak_list");
        let grid = self.cloak_grid();
        let current = self
            .own_clan_for_cloaks()
            .map(|tag| (tag.cloak, tag.cloak_colour));
        self.war.cloaks.current = current.and_then(|(cloak, _)| {
            self.cloak_design(CloakOffer {
                cloak,
                price: 0,
                clan_points: 0,
            })
        });
        self.war.cloaks.current_colour = current.map_or(0, |(_, colour)| colour);
        // WKC-110 (Q-2147, Q-2148): the current cell is the opening selection, empty without a current cloak; the
        // first base (page 0, cell 0) backs the pattern cells and the first pattern is selected.
        self.war.cloaks.selection = if grid { Selection::Current } else { Selection::None };
        self.war.cloaks.preview = None;
        self.war.cloaks.grid = if grid {
            let mut cells = Grid::new(&self.war.cloaks.offers);
            cells.base = (!cells.bases.is_empty()).then_some(0);
            cells.pattern = (!cells.patterns.is_empty()).then_some(0);
            cells
        } else {
            Grid::default()
        };
        self.war.cloaks.angle = self
            .content
            .profile
            .float("wkc.cloak.turn_start")
            .unwrap_or(-20.0) as f32;
        self.war.cloaks.colour = 0;
        self.war.cloaks.swatch = None;
        self.war.cloaks.page = 0;
        // WKC-110 (Q-2499): opening the shop shows the first page of patterns.
        self.war.cloaks.pattern_page = 0;
        let swatches = self.cloak_swatches();
        if self.cloak_tintable() && swatches.is_empty() && self.war_show(PALETTE, Some(npc)) {
            if let Some(node) = self.war_node_mut(PALETTE, "img_palette") {
                node.click_on_press = true;
            }
            self.palette_image_takes_presses();
            self.open_palette_entries();
            if let (Some(shop), Some(id)) = (
                self.war_window(SHOP).and_then(|id| self.ui.windows.window(id)),
                self.war_window(PALETTE),
            ) {
                let [_, top, right, _] = shop.rect();
                self.ui.windows.move_to(id, [right, top]);
            }
        }
        self.render_cloak_shop();
    }

    /// WKC-108: a press on `img_palette` takes the texel under the pointer, so it must reach the image. A package's
    /// palette layout may draw an unnamed control over the picture after it (an area as large as the picture;
    /// MAP-198F leaves such an area out of the look it names, Q-2497), and the pointer walk asks the front control
    /// first (UIS-021), so that control would take the press and the image would never see it. Every control drawn in
    /// front of the image over its rectangle that has no name and that no binding names (`img_palette`, the entries
    /// and `apply` of WKC-108A) takes no pointer input and keeps its look. Named and bound controls keep taking
    /// presses, even over the picture; only leaves are touched, so no group's children change.
    fn palette_image_takes_presses(&mut self) {
        let bound: Vec<NodeId> = PALETTE_ENTRIES
            .iter()
            .chain(&["apply", "img_palette"])
            .filter_map(|path| self.war_control(PALETTE, path))
            .collect();
        let Some(id) = self.war_window(PALETTE) else {
            return;
        };
        let Some(image) = self.war_control(PALETTE, "img_palette") else {
            return;
        };
        let Some(tree) = self.ui.windows.window_mut(id).map(|window| &mut window.tree) else {
            return;
        };
        let Some(picture) = tree.node(image).map(|node| node.rect) else {
            return;
        };
        let over: Vec<NodeId> = drawing_order(tree)
            .into_iter()
            .skip_while(|&node| node != image)
            .skip(1)
            .filter(|node| !bound.contains(node))
            .filter(|&node| {
                tree.node(node).is_some_and(|node| {
                    node.control_id.is_empty() && node.children().is_empty() && overlaps(node.rect, picture)
                })
            })
            .collect();
        for control in over {
            if let Some(node) = tree.node_mut(control) {
                node.ignores_input = true;
            }
        }
    }

    fn close_cloak_shop(&mut self) {
        self.close_box(APPROVAL);
        self.war.cloaks.approval = None;
        self.war_hide(SHOP);
        self.war_hide(PALETTE);
    }

    fn cloak_price(&self, design: &Design) -> String {
        // WKC-111: money shows grouped by `wkc.number.group` in an untyped slot; typed slots take the number (STR-010).
        let (kind, number, price) = if design.offer.price > 0 {
            ("money", design.offer.price, self.war_grouped(design.offer.price))
        } else {
            let points = design.offer.clan_points;
            ("points", points, points.to_string())
        };
        self.content
            .profile
            .get("wkc.cloak.price")
            .and_then(|formats| field(formats, kind))
            .and_then(profile_str)
            .map_or_else(
                || price.clone(),
                |id| self.war_text(id, &[(kind, Value::Shown { text: &price, number })]),
            )
    }

    fn selected_cloak(&self) -> Option<&Design> {
        match self.war.cloaks.selection {
            Selection::Current => self.war.cloaks.current.as_ref(),
            Selection::Offer(index) => self.war.cloaks.offers.get(index),
            Selection::None => None,
        }
    }

    /// WKC-110 (Q-2147, Q-2159): the row a pattern press previews while the current cloak stays selected.
    fn previewed_cloak(&self) -> Option<&Design> {
        match (self.war.cloaks.selection, self.war.cloaks.preview) {
            (Selection::Current, Some(index)) => self.war.cloaks.offers.get(index),
            _ => None,
        }
    }

    fn cloak_grade(&self, design: &Design) -> String {
        let text = crate::hud::Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        };
        let line = crate::m11::clan::cloak::grade_line(text, &self.content.tables, design.offer.cloak)
            .unwrap_or_default();
        // WKC-110 (Q-1550): `wkc.cloak.grade` wraps CSC-014's grade line in both cloak modes; its default is `{grade}`.
        match self.content.profile.str("wkc.cloak.grade") {
            Some(id) if !line.is_empty() => self.war_text(id, &[("grade", Value::Text(&line))]),
            _ => line,
        }
    }

    fn render_cloak_shop(&mut self) {
        // Q-2159: while a design is previewed, the texts show the previewed row.
        let selected = self.previewed_cloak().or_else(|| self.selected_cloak());
        self.war_text_set(
            SHOP,
            "text_grade",
            selected.map_or_else(String::new, |design| self.cloak_grade(design)),
        );
        let show_tint = self.cloak_tintable();
        for (index, (path, _)) in self.cloak_swatches().iter().enumerate() {
            self.war_hidden(SHOP, path, !show_tint);
            let set = self.war.cloaks.swatch == Some(index);
            if let Some(node) = self.war_node_mut(SHOP, path) {
                node.set_checked(set);
            }
        }
        if self.cloak_grid() {
            let price = match (self.war.cloaks.selection, self.previewed_cloak()) {
                (_, Some(design)) => self.cloak_price(design),
                (Selection::Current, None) if self.war.cloaks.current.is_some() => {
                    self.war_format("wkc.cloak.current", &[])
                }
                // Q-2148: the empty current cell shows `wkc.cloak.none`.
                (Selection::Current | Selection::None, None) => self.war_format("wkc.cloak.none", &[]),
                (Selection::Offer(_), None) => self
                    .selected_cloak()
                    .map_or_else(String::new, |design| self.cloak_price(design)),
            };
            self.war_text_set(SHOP, "text_price", price);
            let current_missing = self.war.cloaks.current.is_none();
            for name in ["img_current", "img_current_back", "area_current"] {
                self.war_hidden(SHOP, name, current_missing);
            }
            let bases = self.cloak_rows(&["area_base{n}", "img_base{n}"]);
            let count = bases.len();
            self.war_text_set(SHOP, "text_base_page", (self.war.cloaks.page + 1).to_string());
            for (slot, paths) in bases.iter().enumerate() {
                let empty = self
                    .war
                    .cloaks
                    .grid
                    .bases
                    .get(self.war.cloaks.page * count + slot)
                    .is_none();
                self.cloak_cell(paths, empty);
            }
            let patterns = self.cloak_rows(&["area_pattern{n}", "img_pattern{n}", "img_pattern_back{n}"]);
            let first = self.cloak_pattern_offset(patterns.len());
            if self.cloak_pattern_paged() {
                self.war_text_set(
                    SHOP,
                    "text_pattern_page",
                    (self.war.cloaks.pattern_page + 1).to_string(),
                );
            }
            for (slot, paths) in patterns.iter().enumerate() {
                let (base, _) = self.cloak_pattern_at(slot);
                let empty = self.war.cloaks.grid.offer(base, first + slot).is_none();
                self.cloak_cell(paths, empty);
            }
            self.cloak_picture("img_current");
            self.cloak_picture("img_current_back");
        } else {
            let rows = self.cloak_rows(&["btn_cloak{n}", "img_cloak{n}", "text_name{n}", "text_price{n}"]);
            let page = if self.war.cloaks.offers.is_empty() {
                String::new()
            } else {
                (self.war.cloaks.page + 1).to_string()
            };
            self.war_text_set(SHOP, "text_page", page);
            for (slot, paths) in rows.iter().enumerate() {
                let [button, image, label, price] = paths.as_slice() else {
                    continue;
                };
                let index = self.war.cloaks.page * rows.len() + slot;
                let design = self.war.cloaks.offers.get(index);
                let checked = self.war.cloaks.selection == Selection::Offer(index);
                let empty = design.is_none();
                let text = design.map_or_else(String::new, |design| design.label.clone());
                let cost = design.map_or_else(String::new, |design| self.cloak_price(design));
                self.war_text_set(SHOP, label, text);
                self.war_text_set(SHOP, price, cost);
                self.cloak_cell(paths, empty);
                self.cloak_picture(image);
                if let Some(node) = self.war_node_mut(SHOP, button) {
                    node.set_checked(checked);
                }
            }
        }
    }

    fn cloak_cell(&mut self, paths: &[String], empty: bool) {
        for path in paths {
            self.war_hidden(SHOP, path, empty);
            self.cloak_picture(path);
        }
    }

    fn cloak_picture(&mut self, path: &str) {
        if let Some(node) = self.war_node_mut(SHOP, path) {
            node.set_image_texture(None, |_| None);
        }
    }

    pub(super) fn advance_cloaks(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        if !self.war_visible(SHOP) && self.war_visible(PALETTE) {
            self.war_hide(PALETTE);
        }
        if modal {
            return;
        }
        for window in ["cloak_list", SHOP, PALETTE] {
            if escape.is_some() && escape == self.war_window(window) {
                if window == SHOP {
                    self.close_cloak_shop();
                } else {
                    self.war_hide(window);
                }
                return;
            }
        }
        if self.war_active("cloak_list") {
            if self.war_pressed(frame, "cloak_list", "btn_close") {
                self.war_hide("cloak_list");
            } else if self.war_pressed(frame, "cloak_list", "btn_mantle")
                && let Some(npc) = self.war_npc("cloak_list")
            {
                self.open_cloak_shop(npc);
            } else if self.war_pressed(frame, "cloak_list", "btn_application") {
                let action = self
                    .content
                    .profile
                    .str("wkc.cloak.symbol_action")
                    .unwrap_or("social:symbol")
                    .to_owned();
                self.war_hide("cloak_list");
                if let Some((verb, operand)) = action.split_once(':') {
                    let action = match verb {
                        "social" => Action::Social,
                        "server" => Action::Server,
                        "window" => Action::Window,
                        _ => return,
                    };
                    self.hud_action(action, Some(ActionArgument::Text(operand.to_owned())));
                }
            }
        }
        if !self.war_active(SHOP) {
            return;
        }
        if self.war_pressed(frame, SHOP, "btn_close") {
            self.close_cloak_shop();
            return;
        }
        self.cloak_colour_input(frame);
        if self.cloak_grid() {
            self.cloak_grid_input(frame);
        } else {
            self.cloak_row_input(frame);
        }
        if self.war_pressed(frame, SHOP, "btn_buy") {
            self.confirm_cloak();
        }
    }

    fn cloak_colour_input(&mut self, frame: &UiFrame) {
        if !self.cloak_tintable() {
            return;
        }
        if let Some((index, (_, colour))) = self
            .cloak_swatches()
            .into_iter()
            .enumerate()
            .find(|(_, (path, _))| self.war_pressed(frame, SHOP, path))
        {
            self.war.cloaks.swatch = (self.war.cloaks.swatch != Some(index)).then_some(index);
            self.war.cloaks.colour = self.war.cloaks.swatch.map_or(0, |_| colour);
            self.render_cloak_shop();
        } else if self.war_active(PALETTE)
            && let Some(id) = self.war_control(PALETTE, "img_palette")
            && frame.events.contains(&UiEvent::Down { node: id })
            && let Some(point) = frame.input.cursor
            && let Some(node) = self.war_node(PALETTE, "img_palette")
            && let NodeKind::Image {
                texture: Some(texture),
                uv,
                ..
            } = &node.kind
            && let Some(colour) = self
                .content
                .cloak_palettes
                .get(texture)
                .and_then(|picker| picker.sample(node.rect, *uv, point))
        {
            self.war.cloaks.colour = colour;
            self.write_palette_entries(colour);
        } else if self.war_active(PALETTE)
            && self.cloak_palette_entries()
            && self.war_pressed(frame, PALETTE, "apply")
        {
            // WKC-108A (Q-2422): `apply` takes the entries as the colour, as a click on the image does.
            let [red, green, blue] = PALETTE_ENTRIES.map(|path| {
                palette_component(
                    self.war_node(PALETTE, path)
                        .and_then(|node| node.text.as_deref())
                        .unwrap_or_default(),
                )
            });
            let colour = u32::from_be_bytes([0, red, green, blue]);
            // Q-2497: the entries then show the numbers used (more than 255 as 255, empty as 0).
            self.write_palette_entries(colour);
            if colour == 0 {
                // Q-2497: 0 means "no colour", so all three 0 take none: `wkc.cloak.black_refused` shows in an `ok`
                // box (none when unset) and the colour chosen before stays.
                self.war_box(self.war_format("wkc.cloak.black_refused", &[]));
            } else {
                self.war.cloaks.colour = colour;
            }
        }
    }

    /// WKC-108A (Q-2422): whether `cloak_palette` binds the three entries and `apply`; with fewer, none is used.
    pub(super) fn cloak_palette_entries(&self) -> bool {
        PALETTE_ENTRIES
            .iter()
            .chain(&["apply"])
            .all(|path| self.war_control(PALETTE, path).is_some())
    }

    /// WKC-108A (Q-2422): the entries take digits only, at most three, and open empty (colour 0).
    fn open_palette_entries(&mut self) {
        if !self.cloak_palette_entries() {
            return;
        }
        for path in PALETTE_ENTRIES {
            if let Some(node) = self.war_node_mut(PALETTE, path) {
                if let NodeKind::Entry(style) = &mut node.kind {
                    style.digits = true;
                    style.max_bytes = 3;
                }
                node.control = ControlState::Entry(Default::default());
                node.text = Some(String::new());
            }
        }
    }

    /// WKC-108A (Q-2422): a colour taken from `img_palette` is written into the entries as 0 to 255.
    fn write_palette_entries(&mut self, colour: u32) {
        if !self.cloak_palette_entries() {
            return;
        }
        let [_, red, green, blue] = colour.to_be_bytes();
        for (path, value) in PALETTE_ENTRIES.into_iter().zip([red, green, blue]) {
            self.war_text_set(PALETTE, path, value.to_string());
        }
    }

    fn cloak_page(&mut self, frame: &UiFrame, prev: &str, next: &str, size: usize, total: usize) -> bool {
        if size == 0 {
            return false;
        }
        let last = total.div_ceil(size).saturating_sub(1);
        let page = self.war.cloaks.page;
        let new_page = if self.war_pressed(frame, SHOP, prev) {
            page.saturating_sub(1)
        } else if self.war_pressed(frame, SHOP, next) {
            (page + 1).min(last)
        } else {
            page
        };
        self.war.cloaks.page = new_page;
        new_page != page
    }

    /// WKC-110 (Q-2499): whether `cloak_shop` binds both pattern page buttons; without them the patterns use one page.
    fn cloak_pattern_paged(&self) -> bool {
        ["btn_pattern_prev", "btn_pattern_next"]
            .iter()
            .all(|path| self.war_control(SHOP, path).is_some())
    }

    /// WKC-110 (Q-2499): the pattern shown in the first pattern cell: the page times the number of cells.
    fn cloak_pattern_offset(&self, cells: usize) -> usize {
        if self.cloak_pattern_paged() {
            self.war.cloaks.pattern_page * cells
        } else {
            0
        }
    }

    /// WKC-110 (Q-2499): the pattern page a press on `btn_pattern_prev` or `btn_pattern_next` turns to, without
    /// wrapping, up to the page of the last pattern that has a listed row for the selected base; none when the page
    /// stays.
    fn cloak_pattern_turn(&self, frame: &UiFrame, cells: usize) -> Option<usize> {
        if cells == 0 || !self.cloak_pattern_paged() {
            return None;
        }
        let grid = &self.war.cloaks.grid;
        let last = grid
            .base
            .and_then(|base| {
                grid.pairs
                    .keys()
                    .filter(|(row_base, _)| *row_base == base)
                    .map(|(_, pattern)| *pattern)
                    .max()
            })
            .map_or(0, |pattern| pattern / cells);
        let page = self.war.cloaks.pattern_page;
        let turned = if self.war_pressed(frame, SHOP, "btn_pattern_prev") {
            page.saturating_sub(1)
        } else if self.war_pressed(frame, SHOP, "btn_pattern_next") {
            (page + 1).min(last)
        } else {
            page
        };
        (turned != page).then_some(turned)
    }

    fn cloak_row_input(&mut self, frame: &UiFrame) {
        let rows = self.cloak_rows(&["btn_cloak{n}", "img_cloak{n}", "text_name{n}", "text_price{n}"]);
        if self.cloak_page(
            frame,
            "btn_prev",
            "btn_next",
            rows.len(),
            self.war.cloaks.offers.len(),
        ) {
            self.war.cloaks.selection = Selection::None;
            self.render_cloak_shop();
        } else if let Some(slot) = rows.iter().position(|paths| {
            paths
                .first()
                .is_some_and(|path| self.war_pressed(frame, SHOP, path))
        }) {
            let candidate = self.war.cloaks.page * rows.len() + slot;
            if self.war.cloaks.offers.get(candidate).is_some() {
                self.war.cloaks.selection = Selection::Offer(candidate);
                self.render_cloak_shop();
            }
        }
    }

    fn cloak_grid_input(&mut self, frame: &UiFrame) {
        let focus = self.war_focused(SHOP);
        // UIS-020 (Q-2594): the wheel turns the grid while the shop is the window under the cursor.
        let wheel = if focus
            && frame.input.cursor.is_some_and(|point| {
                self.war_window(SHOP)
                    .is_some_and(|id| self.ui.windows.window_at(point, |_| true) == Some(id))
            }) {
            frame.input.wheel[1]
        } else {
            0.0
        };
        let left =
            self.war_pressed(frame, SHOP, "btn_turn_left") || (focus && key(frame, NamedKey::ArrowLeft));
        let right =
            self.war_pressed(frame, SHOP, "btn_turn_right") || (focus && key(frame, NamedKey::ArrowRight));
        let step = self.content.profile.float("wkc.cloak.turn_step").unwrap_or(10.0) as f32;
        let delta = step * (i32::from(right) as f32 - i32::from(left) as f32 - wheel);
        if delta != 0.0 {
            self.war.cloaks.angle = turn_preview(self.war.cloaks.angle, delta);
        }
        let bases = self.cloak_rows(&["area_base{n}", "img_base{n}"]);
        let patterns = self.cloak_rows(&["area_pattern{n}", "img_pattern{n}", "img_pattern_back{n}"]);
        if let Some(flip) = self.war.cloaks.grid.flip {
            if (self.time.now - flip.started) * self.cloak_flip_rate() < patterns.len() as f64 {
                self.render_cloak_shop();
                return;
            }
            self.war.cloaks.grid.flip = None;
            self.render_cloak_shop();
        }
        if self.cloak_page(
            frame,
            "btn_base_prev",
            "btn_base_next",
            bases.len(),
            self.war.cloaks.grid.bases.len(),
        ) {
            self.render_cloak_shop();
        } else if let Some(page) = self.cloak_pattern_turn(frame, patterns.len()) {
            // Q-2499: the selected pattern stays selected on another page.
            self.war.cloaks.pattern_page = page;
            self.render_cloak_shop();
        } else if self.war_pressed(frame, SHOP, "area_current") && self.war.cloaks.current.is_some() {
            // Q-2147: the selected base and pattern stay; the model wears the current cloak again.
            self.war.cloaks.selection = Selection::Current;
            self.war.cloaks.preview = None;
            self.render_cloak_shop();
        } else if let Some(slot) = bases.iter().position(|paths| {
            paths
                .first()
                .is_some_and(|path| self.war_pressed(frame, SHOP, path))
        }) {
            let base = self.war.cloaks.page * bases.len() + slot;
            let current = self.war.cloaks.selection == Selection::Current;
            if (current || self.war.cloaks.grid.base != Some(base))
                && self.war.cloaks.grid.bases.get(base).is_some()
            {
                // Q-2147, Q-2159: choosing a base takes the selection off the current cloak and resets the colour;
                // the selected pattern is kept, so the selection is the row of (new base, that pattern), if any, and
                // the cells flip even for the same base.
                let prior = self.war.cloaks.grid.base.replace(base);
                self.war.cloaks.selection = self
                    .war
                    .cloaks
                    .grid
                    .pattern
                    .and_then(|pattern| self.war.cloaks.grid.offer(Some(base), pattern))
                    .map_or(Selection::None, Selection::Offer);
                self.war.cloaks.preview = None;
                self.war.cloaks.colour = 0;
                self.war.cloaks.swatch = None;
                // Q-2499: choosing a base shows the first page of patterns.
                self.war.cloaks.pattern_page = 0;
                if self.cloak_flip_rate() > 0.0 {
                    self.war.cloaks.grid.flip = Some(Flip {
                        previous: prior,
                        started: self.time.now,
                    });
                }
                self.render_cloak_shop();
            }
        } else if let Some(pattern) = patterns
            .iter()
            .position(|paths| {
                paths
                    .first()
                    .is_some_and(|path| self.war_pressed(frame, SHOP, path))
            })
            .map(|slot| self.cloak_pattern_offset(patterns.len()) + slot)
            && let Some(index) = self.war.cloaks.grid.offer(self.war.cloaks.grid.base, pattern)
        {
            self.war.cloaks.grid.pattern = Some(pattern);
            if self.war.cloaks.selection == Selection::Current {
                // Q-2147: the model previews (selected base, pattern), but the current cloak stays selected.
                self.war.cloaks.preview = Some(index);
            } else {
                self.war.cloaks.selection = Selection::Offer(index);
            }
            self.render_cloak_shop();
        }
    }

    fn cloak_flip_rate(&self) -> f64 {
        self.content.profile.float("wkc.cloak.flip").unwrap_or_default()
    }

    fn cloak_pattern_at(&self, index: usize) -> (Option<usize>, f32) {
        let grid = &self.war.cloaks.grid;
        let Some(flip) = grid.flip else {
            return (grid.base, 1.0);
        };
        let position = ((self.time.now - flip.started) * self.cloak_flip_rate() - index as f64) as f32;
        let width = (2.0 * position.clamp(0.0, 1.0) - 1.0).abs();
        (if position < 0.5 { flip.previous } else { grid.base }, width)
    }

    fn confirm_cloak(&mut self) {
        let Some(npc) = self.war_npc(SHOP) else { return };
        let current = self.war.cloaks.selection == Selection::Current;
        let selected = self.selected_cloak();
        // Q-2148: the empty current cell still shows the repaint box.
        if selected.is_none() && !current {
            return;
        }
        let chosen = self.war.cloaks.colour;
        let key = if current {
            "wkc.cloak.confirm_repaint"
        } else if self.cloak_grid() && chosen != 0 {
            "wkc.cloak.confirm_tinted"
        } else {
            "wkc.cloak.confirm"
        };
        let price = selected.map_or_else(String::new, |design| self.cloak_price(design));
        let label = selected.map_or("", |design| design.label.as_str());
        let points = self.war.cloaks.tint_points.map_or(Value::Blank, Value::UInt);
        let text = self.war_format(
            key,
            &[
                ("name", Value::Text(label)),
                ("price", Value::Text(&price)),
                ("points", points),
            ],
        );
        let purchase = Purchase {
            npc,
            cloak: selected.map(|design| design.offer.cloak),
            colour: chosen,
        };
        if text.is_empty() {
            return;
        }
        self.post_resolved_box(PostedBox {
            role: APPROVAL.into(),
            text,
            text_id: key.into(),
            title_id: None,
            title: None,
            style: MessageStyle::YesNo,
            behaviour: MessageBehaviour::None,
        });
        if self.has_yes_no_controls(APPROVAL) {
            self.war.cloaks.approval = Some(purchase);
        } else {
            self.close_box(APPROVAL);
        }
    }

    pub(in crate::front) fn cloak_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if role != APPROVAL {
            return false;
        }
        if let Some(purchase) = self.war.cloaks.approval.take()
            && answer == BoxAnswer::Yes
            && self.war_active(SHOP)
            && self.war_npc(SHOP) == Some(purchase.npc)
        {
            if purchase.colour != 0 && self.war.cloaks.tint_points.is_none() {
                self.war_box(self.war_format("wkc.cloak.tint_refused", &[]));
                self.war.cloaks.colour = 0;
                self.war.cloaks.swatch = None;
                self.render_cloak_shop();
            } else if !self.own_clan_for_cloaks().is_some_and(|tag| {
                i64::from(tag.duty) == self.content.profile.int("clans.chief_duty").unwrap_or(1)
            }) {
                self.war_result("CloakResult", None, WkcCode::NotLeader);
            } else if let Some(cloak) = purchase.cloak {
                self.war_request(
                    SHOP,
                    "CloakResult",
                    "",
                    ClientMessage::CloakBuy {
                        npc: purchase.npc,
                        cloak,
                        colour: purchase.colour,
                    },
                );
            }
            // Q-2148: Yes on the empty current cell sends nothing.
        }
        true
    }

    /// Model inputs for the cloak shop, with the shop's current turn.
    pub fn cloak_character_preview(&self) -> Option<crate::items::preview::PreviewRequest> {
        if !self.cloak_grid() || !self.war_visible(SHOP) {
            return None;
        }
        let rect = self.war_node(SHOP, "area_char")?.rect;
        let own = self.world_entities()?.own_entity()?;
        // Q-2147, Q-2159: a pattern pressed while the current cloak is selected is worn, with the chosen colour alone.
        let previewed = self.previewed_cloak();
        let cloak = previewed.or_else(|| self.selected_cloak()).map(|design| {
            let colour = self.war.cloaks.colour;
            let colour =
                if colour == 0 && previewed.is_none() && self.war.cloaks.selection == Selection::Current {
                    self.war.cloaks.current_colour
                } else {
                    colour
                };
            BackOverride {
                model: design.model,
                replace_worn: self.content.profile.bool("clans.cloak_replaces").unwrap_or(true),
                material: CloakMaterial {
                    base: design.base.clone(),
                    blend: design.pattern.clone(),
                    emblem: None,
                    colour,
                },
            }
        });
        let mut preview = self.equipped_preview((rect, own.outfit.equipment.clone()))?;
        preview.dressing.cloak = cloak;
        preview.angle = self.war.cloaks.angle.to_radians();
        Some(preview)
    }

    /// WKC-110: the character model in `area_char`. It draws at that area's place in the window's drawing order
    /// (LAY-002, Q-1646), so the window's later layout controls draw over it, while the cloak pictures, outlines
    /// and swatches of [Self::cloak_shop_overlay] draw after all of its controls.
    pub(in crate::front) fn cloak_shop_model(&self) -> Option<AreaModel> {
        if !self.cloak_grid() {
            return None;
        }
        let window = self
            .war_window(SHOP)
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.visible())?;
        let area = self.war_control(SHOP, "area_char")?;
        Some(AreaModel {
            root: window.tree.root()?,
            area,
            quad: picture(
                CLOAK_TEXTURE,
                window.tree.node(area)?.rect.map(|value| value as f32),
            ),
        })
    }

    pub(in crate::front) fn cloak_shop_overlay(&self, output: &mut Vec<(NodeId, UiQuad)>) {
        let Some(window) = self
            .war_window(SHOP)
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.visible())
        else {
            return;
        };
        let Some(root) = window.tree.root() else { return };
        let state = &self.war.cloaks;
        let mut emit = |quad| output.push((root, quad));
        let area = |path: &str| {
            self.war_control(SHOP, path)
                .filter(|&id| window.tree.is_visible(id))
                .and_then(|id| window.tree.node(id))
                .map(|node| node.rect.map(|value| value as f32))
        };
        let colour = self
            .content
            .profile
            .int("wkc.cloak.select_colour")
            .unwrap_or(0xff00ff00) as u32;
        if self.cloak_grid() {
            let bases = self.cloak_rows(&["area_base{n}", "img_base{n}"]);
            for (slot, paths) in bases.iter().enumerate() {
                let index = state.page * bases.len() + slot;
                let Some(rect) = paths.get(1).and_then(|path| area(path.as_str())) else {
                    continue;
                };
                if let Some(Some(texture)) = state.grid.bases.get(index) {
                    emit(picture(texture, rect));
                }
                // WKC-110 (Q-2147): no base cell is outlined while the current cloak is selected.
                if state.grid.base == Some(index) && state.selection != Selection::Current {
                    outline(rect, colour, &mut emit);
                }
            }
            let patterns = self.cloak_rows(&["area_pattern{n}", "img_pattern{n}", "img_pattern_back{n}"]);
            // WKC-110 (Q-2499): the cells show the pattern page; the selected pattern is outlined only on its page.
            let first = self.cloak_pattern_offset(patterns.len());
            for (slot, paths) in patterns.iter().enumerate() {
                let (base, width) = self.cloak_pattern_at(slot);
                let index = first + slot;
                let Some(design) = state
                    .grid
                    .offer(base, index)
                    .and_then(|index| state.offers.get(index))
                else {
                    continue;
                };
                for (path, texture) in paths.iter().skip(1).rev().zip([&design.base, &design.pattern]) {
                    if let (Some(rect), Some(texture)) = (area(path), texture) {
                        emit(picture(texture, narrow(rect, width)));
                    }
                }
                if state.grid.pattern == Some(index)
                    && let Some(rect) = paths.get(1).and_then(|path| area(path))
                {
                    outline(rect, colour, &mut emit);
                }
            }
            if let Some(current) = &state.current {
                for (path, texture) in [
                    ("img_current_back", &current.base),
                    ("img_current", &current.pattern),
                ] {
                    if let (Some(rect), Some(texture)) = (area(path), texture) {
                        emit(picture(texture, rect));
                    }
                }
            }
            // Q-2148: the current cell is outlined when selected, empty or not, at `img_current`'s rect (hidden
            // without a current cloak), or `area_current`'s when the layout has no `img_current`.
            if state.selection == Selection::Current
                && let Some(rect) = ["img_current", "area_current"].into_iter().find_map(|path| {
                    self.war_control(SHOP, path)
                        .and_then(|id| window.tree.node(id))
                        .map(|node| node.rect.map(|value| value as f32))
                })
            {
                outline(rect, colour, &mut emit);
            }
        } else {
            let rows = self.cloak_rows(&["btn_cloak{n}", "img_cloak{n}", "text_name{n}", "text_price{n}"]);
            for (slot, paths) in rows.iter().enumerate() {
                let Some(rect) = paths.get(1).and_then(|path| area(path)) else {
                    continue;
                };
                let Some(design) = state.offers.get(state.page * rows.len() + slot) else {
                    continue;
                };
                for texture in [&design.base, &design.pattern].into_iter().flatten() {
                    emit(picture(texture, rect));
                }
            }
        }
        if self.cloak_tintable() {
            for (index, (path, rgb)) in self.cloak_swatches().iter().enumerate() {
                if let Some(rect) = area(path) {
                    emit(solid(rect, 0xff000000 | rgb));
                    if state.swatch == Some(index) {
                        outline(rect, colour, &mut emit);
                    }
                }
            }
        }
    }
}

fn picture(texture: &str, rect: [f32; 4]) -> UiQuad {
    UiQuad {
        texture: UiTexture::MappedAsset {
            id: texture.into(),
            angle: 0.0,
        },
        rect,
        uv: [0.0, 0.0, 1.0, 1.0],
        colour: u32::MAX,
        filter: UiFilter::Point,
    }
}

fn solid(rect: [f32; 4], colour: u32) -> UiQuad {
    UiQuad {
        texture: UiTexture::Solid,
        rect,
        uv: [0.0; 4],
        colour,
        filter: UiFilter::Point,
    }
}

fn outline([l, t, r, b]: [f32; 4], colour: u32, emit: &mut impl FnMut(UiQuad)) {
    for rect in [
        [l, t, r, t + 1.0],
        [l, b - 1.0, r, b],
        [l, t, l + 1.0, b],
        [r - 1.0, t, r, b],
    ] {
        emit(solid(rect, colour));
    }
}

fn narrow([l, t, r, b]: [f32; 4], fraction: f32) -> [f32; 4] {
    let middle = (l + r) * 0.5;
    let spread = (r - l) * 0.5 * fraction;
    [middle - spread, t, middle + spread, b]
}
