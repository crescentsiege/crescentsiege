//! IXC-001 form choice, preview, showcase, character seal and fortune windows.
//! The form chooser is the disguise surface and rentals use the existing menus and shops.

use std::collections::BTreeMap;

use cs_formats::{strings::format::Value, table::Value as Column};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        items_ui::CellRole,
        merchant_profile::{preview_light, preview_store_action},
        merchant_tables::PREVIEW_ITEMS,
        ui_bindings::Kind as BindingKind,
    },
};
use cs_ui::{
    UiEvent, UiFrame,
    draw::{UiFilter, UiQuad, UiTexture},
    input::NamedKey,
    tree::UiTree,
};
use cs_world::{
    items::{ItemValue, SlotRole},
    looks::{Appearance, FormLook, LookSource},
};

use crate::items::{
    core::{Cell, Source},
    preview::{Dressing, ITEM_TEXTURE, Portrait, PreviewRequest, turn_preview},
};

use super::{
    field,
    merchant_ui::{Effect, Ui, field_int, key, listing},
    paths, string,
};

pub(super) const PREVIEW: &str = "preview";
pub(super) const TABS: &str = "preview_tabs";

#[derive(Debug, Default)]
pub(super) struct Preview {
    tab: Option<i64>,
    sub_tab: i64,
    page: usize,
    pages: usize,
    entries: Vec<usize>,
    equipment: BTreeMap<u8, u32>,
    form: Option<FormLook>,
    yaw: f32,
    turning: i8,
    pub(super) cells: Vec<Cell>,
}

impl Preview {
    pub(super) fn open(&mut self, ui: &mut Ui<'_, '_>, tab: Option<u8>) {
        if !ui.show(PREVIEW) {
            return;
        }
        self.reset_model();
        self.yaw = ui.data.profile.float("ixc.preview.start_angle").unwrap_or(0.0) as f32;
        self.turning = 0;
        ui.set_shown(
            PREVIEW,
            "btn_store",
            preview_store_action(ui.data.profile).is_some(),
        );
        if ui.data.profile.str("ixc.preview.tab_layout").is_some()
            && let (Some(parent), Some(strip)) = (ui.id(PREVIEW), ui.id(TABS))
        {
            ui.windows.clear_layout_styles(strip);
            ui.windows.show_without_opening(strip, true);
            ui.windows.focus(strip);
            ui.windows.stack_below(parent, strip);
            Self::place_tabs(ui);
        }
        let tabs = ui.data.profile.list("ixc.preview.tabs").unwrap_or_default();
        self.tab = tabs.first().and_then(|row| field_int(row, "tab"));
        if ui.visible(TABS)
            && let Some(tab) = tab.map(i64::from)
            && tabs.iter().any(|row| field_int(row, "tab") == Some(tab))
        {
            self.tab = Some(tab);
        }
        self.reset_tab(ui);
    }

    pub(super) fn close(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some(window) = ui.id(PREVIEW) {
            ui.core.set_merchant_icons(window, BTreeMap::new());
        }
        self.cells.clear();
        self.turning = 0;
        ui.hide(TABS);
        ui.hide(PREVIEW);
    }

    pub(super) fn place_tabs(ui: &mut Ui<'_, '_>) {
        if ui.visible(TABS)
            && let (Some(parent), Some(strip)) = (ui.id(PREVIEW), ui.id(TABS))
            && let Some([left, top, _, _]) = ui.windows.window(parent).map(|window| window.rect())
            && let Some([strip_left, strip_top, _, _]) = ui.windows.window(strip).map(|window| window.rect())
            && [left, top] != [strip_left, strip_top]
        {
            ui.windows.offset_window(
                strip,
                [left.saturating_sub(strip_left), top.saturating_sub(strip_top)],
            );
        }
    }

    fn reset_model(&mut self) {
        self.equipment.clear();
        self.form = None;
    }

    pub(super) fn turn(&mut self, ui: &Ui<'_, '_>, frame: &UiFrame, dt: f32) {
        if !frame.input.left.held || !ui.visible(PREVIEW) {
            self.turning = 0;
        } else if frame.input.left.press {
            let down = |path| {
                frame.events.iter().any(
                    |event| matches!(event, UiEvent::Down { node } if Some(*node) == ui.control(PREVIEW, path)),
                )
            };
            self.turning = i8::from(down("btn_right")) - i8::from(down("btn_left"));
        } else if self.turning != 0 {
            let speed = ui.data.profile.float("ixc.preview.turn_speed").unwrap_or(90.0) as f32;
            self.yaw = turn_preview(self.yaw, f32::from(self.turning) * speed * dt);
        }
    }

    fn select_entry(&mut self, ui: &Ui<'_, '_>, index: u16) {
        let Some(table) = ui.data.tables.get(PREVIEW_ITEMS) else {
            return;
        };
        let Some(row) = self
            .entries
            .get(usize::from(index))
            .and_then(|index| table.row(*index))
        else {
            return;
        };
        let kind = ui
            .data
            .profile
            .list("ixc.preview.tabs")
            .unwrap_or_default()
            .iter()
            .find(|row| field_int(row, "tab") == self.tab)
            .and_then(|row| field(row, "kind"))
            .and_then(string);
        match kind {
            Some("item") => {
                if self.form.is_some() {
                    self.reset_model();
                }
                let Some(catalog) = ui.preview_catalog else { return };
                let Some(body) = ui
                    .data
                    .profile
                    .front_data()
                    .creation
                    .looks(ui.data.player.race.into(), ui.data.player.class.into())
                    .and_then(|look| catalog.looks.get(look))
                    .map(|look| look.body)
                else {
                    return;
                };
                let with = match row.get("with") {
                    Some(Column::List(items)) => items,
                    _ => Vec::new(),
                };
                for number in row.get("item").into_iter().chain(with).filter_map(unsigned) {
                    let Some(item) = catalog.items.resolve(number) else {
                        continue;
                    };
                    let Some(look) = item
                        .model()
                        .and_then(|model| catalog.items.item_look(model, body))
                    else {
                        continue;
                    };
                    let Some(ItemValue::List(slots)) = item.get("slots") else {
                        continue;
                    };
                    if self.equipment.values().any(|&equipped| equipped == number) {
                        continue;
                    }
                    let candidates: Vec<_> = slots
                        .into_iter()
                        .filter_map(|value| catalog.items.slots().get(u8::try_from(unsigned(value)?).ok()?))
                        .filter(|slot| {
                            if !look.hides.is_empty() {
                                return true;
                            }
                            match slot.role {
                                SlotRole::Body => look.part.is_some(),
                                // ITM-090 (Q-2609): a costume also shows by the parts its companions bring.
                                SlotRole::Costume => {
                                    look.part.is_some()
                                        || !slot.covers.is_empty()
                                        || !slot.companions.is_empty()
                                }
                                SlotRole::RightHand | SlotRole::LeftHand | SlotRole::Back => {
                                    look.plug.is_some()
                                }
                                SlotRole::Other => false,
                            }
                        })
                        .map(|slot| u16::from(slot.id))
                        .collect();
                    let slot = cs_profile::rules::default_auto_equip_slot(&candidates, |slot| {
                        self.equipment.contains_key(&(slot as u8))
                    });
                    if let Some(slot) = slot {
                        self.equipment.insert(slot as u8, number);
                    }
                }
            }
            Some("form") => {
                let forms = crate::front::roles::held_table(ui.data.tables, ui.data.profile, "forms");
                let Some(form) = row.get("form").and_then(unsigned).and_then(|id| forms?.get(id)) else {
                    return;
                };
                let Some(look) = form.get("look").and_then(unsigned) else {
                    return;
                };
                self.equipment.clear();
                self.form = Some(FormLook {
                    look: Some(look),
                    scale: match form.get("scale") {
                        Some(Column::F32(scale)) => scale,
                        _ => 1.0,
                    },
                    keep_animations: false,
                    right_hand: form.get("right_hand").and_then(unsigned),
                    left_hand: form.get("left_hand").and_then(unsigned),
                });
            }
            _ => {}
        }
    }

    pub(super) fn model(
        &self,
        profile: &Profile,
        source: LookSource,
        rect: cs_formats::layout::Rect,
    ) -> Option<PreviewRequest> {
        let LookSource::Player {
            race_class_look,
            appearance,
            ..
        } = source
        else {
            return None;
        };
        let light = preview_light(profile)?;
        Some(PreviewRequest {
            rect,
            angle: self.yaw.to_radians(),
            dressing: Dressing {
                source: LookSource::Player {
                    race_class_look,
                    appearance: if self.form.is_some() {
                        Appearance::default()
                    } else {
                        appearance
                    },
                    form: self.form,
                },
                equipment: self.equipment.iter().map(|(&slot, &item)| (slot, item)).collect(),
                cloak: None,
                wear: Default::default(),
            },
            portrait: Some(Portrait {
                height: profile.float("ixc.preview.height").unwrap_or(2.0) as f32,
                light,
            }),
        })
    }

    pub(super) fn model_quad(tree: &UiTree, node: cs_ui::NodeId) -> Option<UiQuad> {
        tree.is_visible(node).then_some(())?;
        Some(UiQuad {
            texture: UiTexture::MappedAsset {
                id: ITEM_TEXTURE.into(),
                angle: 0.0,
            },
            rect: tree.node(node)?.rect.map(|value| value as f32),
            uv: [0.0, 0.0, 1.0, 1.0],
            colour: u32::MAX,
            filter: UiFilter::Linear,
        })
    }

    fn sub_tabs<'a>(&self, profile: &'a Profile) -> &'a [ProfileValue] {
        profile
            .list("ixc.preview.tabs")
            .unwrap_or_default()
            .iter()
            .find(|row| field_int(row, "tab") == self.tab)
            .and_then(|row| match field(row, "sub_tabs")? {
                ProfileValue::List(values) => Some(values.as_slice()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn reset_tab(&mut self, ui: &mut Ui<'_, '_>) {
        let subtabs = self.sub_tabs(ui.data.profile);
        self.sub_tab = subtabs
            .iter()
            .find(|row| field_int(row, "sub_tab") == Some(0))
            .or_else(|| subtabs.first())
            .and_then(|row| field_int(row, "sub_tab"))
            .unwrap_or_default();
        let tabs = ui.data.profile.list("ixc.preview.tabs").unwrap_or_default();
        let mut rightmost = None;
        for index in 0..8 {
            let path = format!("btn_tab_{index}");
            let tab = tabs.iter().find(|row| field_int(row, "tab") == Some(index));
            ui.set_shown(TABS, &path, tab.is_some());
            if let Some(tab) = tab {
                if let Some(label) = field(tab, "label")
                    .and_then(string)
                    .and_then(|id| ui.data.text(id, &[]))
                {
                    ui.set_caption(TABS, &path, label);
                }
                if let Some([_, _, right, _]) = ui.layout_rect(TABS, &path) {
                    rightmost = Some(rightmost.map_or(right, |edge: i32| edge.max(right)));
                }
            }
            let path = format!("btn_subtab_{index}");
            let subtab = subtabs
                .iter()
                .find(|row| field_int(row, "sub_tab") == Some(index));
            ui.set_shown(PREVIEW, &path, subtab.is_some());
            if let Some(label) = subtab
                .and_then(|row| field(row, "label"))
                .and_then(string)
                .and_then(|id| ui.data.text(id, &[]))
            {
                let labels = ui
                    .data
                    .profile
                    .list("ixc.preview.subtab_label_controls")
                    .unwrap_or_default();
                if labels.is_empty() {
                    ui.set_caption(PREVIEW, &path, label);
                } else {
                    for child in labels.iter().filter_map(string) {
                        ui.set_text(PREVIEW, &format!("{path}/{child}"), label.clone());
                    }
                }
            }
        }
        if let Some(marker) = ui.data.profile.str("ixc.preview.tab_marker") {
            ui.set_shown(TABS, marker, rightmost.is_some());
            if let (Some(right), Some([l, t, r, b])) = (rightmost, ui.layout_rect(TABS, marker)) {
                ui.place_control(
                    TABS,
                    marker,
                    [right, t, right.saturating_add(r.saturating_sub(l)), b],
                );
            }
        }
        self.page = 0;
        self.render(ui);
    }

    pub(super) fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, window: &str) {
        if key(frame, NamedKey::Escape) || ui.clicked(frame, window, "btn_close") {
            self.close(ui);
        } else if window == TABS {
            if let Some(tab) = (0..8).find(|index| ui.clicked(frame, TABS, &format!("btn_tab_{index}"))) {
                self.tab = Some(tab);
                self.reset_tab(ui);
            }
        } else if let Some(subtab) =
            (0..8).find(|index| ui.clicked(frame, PREVIEW, &format!("btn_subtab_{index}")))
        {
            self.sub_tab = subtab;
            self.page = 0;
            self.render(ui);
        } else if ui.clicked(frame, PREVIEW, "btn_prev") && self.page > 0 {
            self.page -= 1;
            self.render(ui);
        } else if ui.clicked(frame, PREVIEW, "btn_next") && self.page + 1 < self.pages {
            self.page += 1;
            self.render(ui);
        } else if ui.clicked(frame, PREVIEW, "btn_reset") {
            self.reset_model();
        } else if ui.clicked(frame, PREVIEW, "btn_store") {
            if let Some(action) = preview_store_action(ui.data.profile) {
                ui.effects.push(Effect::HudAction(action));
            }
        } else if frame.input.left.press
            && let Some(point) = frame.input.cursor
            && let Some(window) = ui.id(PREVIEW).and_then(|id| ui.windows.window(id))
            && let Some(cell) = self.cells.iter().find(|cell| {
                window.tree.is_visible(cell.node)
                    && window
                        .tree
                        .node(cell.node)
                        .is_some_and(|node| !node.disabled && node.hit_test(point))
            })
            && let Source::Merchant(_, index) = cell.source
        {
            self.select_entry(ui, index);
        }
    }

    fn render(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(window) = ui.id(PREVIEW) else { return };
        let config = ui.data.profile.get("ixc.cells.preview");
        let entries: Vec<_> = paths(config.and_then(|fields| field(fields, "entries")), None).collect();
        let player = ui.data.player;
        let mut rows: Vec<_> = ui
            .data
            .tables
            .get(PREVIEW_ITEMS)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter(|row| {
                self.tab.is_some()
                    && row.get("tab").and_then(unsigned).map(i64::from) == self.tab
                    && row.get("sub_tab").and_then(unsigned).map(i64::from) == Some(self.sub_tab)
                    && matches_filter(row.get("races"), player.race.into())
                    && matches_filter(row.get("nations"), player.nation.into())
            })
            .collect();
        rows.sort_by_key(|row| (row.get("order").and_then(unsigned), row.key()));

        // IXC-003/022: missing controls keep their slot, and an empty preview is page 1 of 1.
        let size = entries.len();
        self.pages = if size == 0 {
            1
        } else {
            rows.len().div_ceil(size).max(1)
        };
        self.page = self.page.min(self.pages - 1);
        let page: Vec<_> = rows.into_iter().skip(self.page * size).take(size).collect();
        self.entries = page.iter().map(|row| row.index()).collect();
        let format = ui
            .data
            .profile
            .str("ixc.preview.page_format")
            .unwrap_or("ixc.preview.page");
        let caption = ui
            .data
            .text(
                format,
                &[
                    ("page", Value::UInt(self.page as u64 + 1)),
                    ("pages", Value::UInt(self.pages as u64)),
                ],
            )
            .unwrap_or_else(|| format!("{} / {}", self.page + 1, self.pages));
        ui.set_text(PREVIEW, "text_page", caption);
        for (role, column) in [("entry_names", "name"), ("entry_texts", "text")] {
            for (index, control) in paths(config.and_then(|fields| field(fields, role)), None).enumerate() {
                let value = match page.get(index).and_then(|row| row.get(column)) {
                    Some(Column::Text(id)) => ui.data.text(id, &[]).unwrap_or_default(),
                    _ => String::new(),
                };
                ui.set_text(PREVIEW, control, value);
            }
        }
        let mut icons = BTreeMap::new();
        self.cells = entries
            .into_iter()
            .enumerate()
            .filter_map(|(index, path)| {
                let node = ui.control_as(PREVIEW, path, BindingKind::Area)?;
                let index = index as u16;
                if let Some(item) = page.get(usize::from(index)).and_then(|row| {
                    row.get("icon")
                        .and_then(unsigned)
                        .or_else(|| row.get("item").and_then(unsigned))
                }) && ui
                    .data
                    .item(item)
                    .and_then(|view| view.get("icon"))
                    .and_then(|value| value.as_asset())
                    .is_some()
                {
                    // IXC-022 leaves the slot clear when the entry has no resolved icon.
                    icons.insert(index, listing(item, 1, 0));
                }
                Some(Cell {
                    window,
                    node,
                    count: None,
                    role: CellRole::Copy,
                    source: Source::Merchant(window, index),
                })
            })
            .collect();
        ui.core.set_merchant_icons(window, icons);
    }
}

fn matches_filter(value: Option<Column<'_>>, player: u64) -> bool {
    matches!(value, Some(Column::List(values)) if values.is_empty() || values.contains(&Column::UInt(player)))
}

fn unsigned(value: Column<'_>) -> Option<u32> {
    match value {
        Column::UInt(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::engine::hud::{Action, ActionArgument};

    use super::*;
    use crate::m13::tests::{Fixture, caption, click, escape, label, press, state_captions, table};

    const PREVIEW_CONTROLS: &[&str] = &[
        "area_model",
        "btn_left",
        "btn_right",
        "btn_reset",
        "btn_store",
        "btn_prev",
        "btn_next",
        "text_page",
        "btn_subtab_0",
        "btn_subtab_0/str_cap",
        "btn_subtab_1",
        "btn_subtab_1/str_cap",
        "btn_subtab_2",
        "area_e0",
        "area_e1",
        "area_e2",
        "area_e3",
        "area_e4",
        "area_e5",
        "str_n0",
        "str_n1",
        "str_n2",
        "str_n3",
        "str_n4",
        "str_n5",
        "str_t0",
        "str_t1",
        "str_t2",
        "btn_close",
    ];

    const STRIP_CONTROLS: &[&str] = &[
        "btn_tab_0",
        "btn_tab_0/str_cap",
        "btn_tab_1",
        "btn_tab_1/str_cap",
        "btn_tab_2",
        "img_marker",
        "btn_close",
    ];

    const ROWS: &str = r#"
[[row]]
id = 1
tab = 0
sub_tab = 0
item = 1
name = "pv.n1"
order = 5
[[row]]
id = 2
tab = 0
sub_tab = 0
item = 1
name = "pv.n2"
text = "pv.t2"
order = 1
[[row]]
id = 3
tab = 0
sub_tab = 0
item = 1
name = "pv.n3"
order = 1
[[row]]
id = 4
tab = 0
sub_tab = 0
item = 1
name = "pv.n4"
races = [9]
order = 0
[[row]]
id = 5
tab = 0
sub_tab = 0
item = 1
name = "pv.n5"
nations = [3]
order = 0
[[row]]
id = 6
tab = 0
sub_tab = 0
item = 1
name = "pv.n6"
races = [2, 9]
order = 2
[[row]]
id = 7
tab = 0
sub_tab = 0
item = 1
name = "pv.n7"
nations = [1]
order = 3
[[row]]
id = 8
tab = 0
sub_tab = 0
item = 1
name = "pv.n8"
order = 4
[[row]]
id = 9
tab = 0
sub_tab = 0
item = 1
name = "pv.n9"
order = 6
[[row]]
id = 10
tab = 0
sub_tab = 0
item = 1
name = "pv.n10"
order = 7
[[row]]
id = 11
tab = 0
sub_tab = 1
item = 1
name = "pv.n11"
order = 0
[[row]]
id = 12
tab = 1
sub_tab = 1
form = 3
name = "pv.n12"
order = 0
"#;

    const TABS_PROFILE: &str = r#"
[ixc.preview]
tab_layout = 'ui/strip.cslayout'
tab_marker = 'img_marker'
start_angle = 30.0
page_format = 'pv.page'
subtab_label_controls = ['str_cap']
tabs = [
    { tab = 0, kind = 'item', label = 'pv.tab0', sub_tabs = [{ sub_tab = 0, label = 'pv.sub0' }, { sub_tab = 1, label = 'pv.sub1' }] },
    { tab = 1, kind = 'form', sub_tabs = [{ sub_tab = 1, label = 'pv.sub1' }] },
]
[ixc.cells.preview]
entries = ['area_e0', 'area_e1', 'area_e2']
entry_names = ['str_n0', 'str_n1', 'str_n2']
entry_texts = ['str_t0', 'str_t1', 'str_t2']
"#;

    /// `controls` with a caption and its shadow under each of the four state pictures of every button in `buttons`.
    fn with_state_captions(controls: &[&str], buttons: &[&str]) -> Vec<String> {
        controls
            .iter()
            .map(|&control| control.to_owned())
            .chain(buttons.iter().flat_map(|&button| state_captions(button)))
            .collect()
    }

    fn setup(profile: &str) -> Fixture {
        let profile = profile.to_owned();
        let preview = with_state_captions(PREVIEW_CONTROLS, &["btn_subtab_0", "btn_subtab_1"]);
        let strip = with_state_captions(STRIP_CONTROLS, &["btn_tab_0", "btn_tab_1"]);
        let preview: Vec<&str> = preview.iter().map(String::as_str).collect();
        let strip: Vec<&str> = strip.iter().map(String::as_str).collect();
        let mut fixture = Fixture::new(&[(PREVIEW, &preview), ("strip", &strip)], move |source| {
            source.insert("profile/ui/item_extras.toml", profile.as_str());
        });
        let mut strings = String::from(
            "\"pv.page\"='{page}/{pages}'\n\"pv.tab0\"='First tab'\n\"pv.sub0\"='All'\n\"pv.sub1\"='Some'\n\"pv.t2\"='Second text'\n",
        );
        for id in 1..=12 {
            strings.push_str(&format!("\"pv.n{id}\"='Entry {id}'\n"));
        }
        fixture.strings("pv", &strings);
        fixture
            .tables
            .insert(PREVIEW_ITEMS.into(), table(PREVIEW_ITEMS, ROWS));
        fixture.tables.insert(
            "forms".into(),
            table(
                "forms",
                "[[row]]\nid = 3\nlook = 7\nscale = 1.5\nright_hand = 21\n",
            ),
        );
        fixture.player.race = 2;
        fixture.player.nation = 1;
        fixture
    }

    fn shown(ui: &Ui<'_, '_>, window: &str, path: &str) -> bool {
        let tree = &ui.windows.window(ui.id(window).unwrap()).unwrap().tree;
        tree.is_visible(ui.control(window, path).unwrap())
    }

    fn names(ui: &Ui<'_, '_>) -> [String; 3] {
        ["str_n0", "str_n1", "str_n2"].map(|path| label(ui, PREVIEW, path))
    }

    #[test]
    fn ixc_020_preview_opens_on_the_requested_tab_with_base_looks_and_sends_nothing() {
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            // FeatureOpen { window: preview, arg } names the tab.
            preview.open(ui, Some(1));
            assert!(ui.visible(PREVIEW));
            assert_eq!(preview.tab, Some(1));
            assert_eq!(preview.page, 0);
            assert_eq!(preview.yaw, 30.0);
            preview.select_entry(ui, 0);
            assert!(preview.form.is_some());
            preview.yaw = 99.0;
            // The HUD `window` action opens the first listed tab, and every opening resets.
            preview.open(ui, None);
            assert_eq!(preview.tab, Some(0));
            assert_eq!(preview.sub_tab, 0);
            assert_eq!(preview.page, 0);
            assert_eq!(preview.yaw, 30.0);
            assert!(preview.form.is_none() && preview.equipment.is_empty());
            // An unlisted tab falls back to the first listed one.
            preview.open(ui, Some(5));
            assert_eq!(preview.tab, Some(0));
            assert!(ui.effects.is_empty());
        });
    }

    /// IXC-021: a tab's label, and a sub-tab's without `subtab_label_controls`, goes into every text below its button,
    /// those under its state pictures too, so no state shows the layout's own text.
    #[test]
    fn ixc_021_tab_and_sub_tab_captions_reach_the_texts_under_every_state_picture() {
        let mut fixture = setup(&TABS_PROFILE.replace("subtab_label_controls = ['str_cap']\n", ""));
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, None);
            assert_eq!(caption(ui, TABS, "btn_tab_0"), "First tab");
            assert_eq!(caption(ui, PREVIEW, "btn_subtab_0"), "All");
            assert_eq!(caption(ui, PREVIEW, "btn_subtab_1"), "Some");
        });
    }

    #[test]
    fn ixc_021_tab_strip_buttons_marker_subtab_labels_and_fallbacks() {
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, None);
            assert!(ui.visible(TABS));
            assert!(shown(ui, TABS, "btn_tab_0") && shown(ui, TABS, "btn_tab_1"));
            assert!(!shown(ui, TABS, "btn_tab_2"));
            assert_eq!(caption(ui, TABS, "btn_tab_0"), "First tab");
            // The marker's left edge sits at the right edge of the last shown tab button.
            let [_, _, right, _] = ui.layout_rect(TABS, "btn_tab_1").unwrap();
            let [left, ..] = ui.node_mut(TABS, "img_marker").unwrap().rect;
            assert_eq!((left, right), (130, 130));
            assert!(shown(ui, TABS, "img_marker"));
            // Sub-tab buttons of the current tab, labelled through the label controls.
            assert!(shown(ui, PREVIEW, "btn_subtab_0") && shown(ui, PREVIEW, "btn_subtab_1"));
            assert!(!shown(ui, PREVIEW, "btn_subtab_2"));
            assert_eq!(label(ui, PREVIEW, "btn_subtab_0/str_cap"), "All");
            assert_eq!(label(ui, PREVIEW, "btn_subtab_1/str_cap"), "Some");
            // Pressing a sub-tab shows its entries from page 0.
            preview.page = 2;
            preview.input(ui, &click(ui, PREVIEW, "btn_subtab_1"), PREVIEW);
            assert_eq!((preview.sub_tab, preview.page), (1, 0));
            assert_eq!(names(ui), ["Entry 11", "", ""]);
            // A tab without sub-tab 0 starts on its first listed sub-tab.
            preview.input(ui, &click(ui, TABS, "btn_tab_1"), TABS);
            assert_eq!((preview.tab, preview.sub_tab, preview.page), (Some(1), 1, 0));
            assert!(!shown(ui, PREVIEW, "btn_subtab_0") && shown(ui, PREVIEW, "btn_subtab_1"));
            assert_eq!(names(ui), ["Entry 12", "", ""]);
            preview.close(ui);
            assert!(!ui.visible(TABS));
        });

        // Without a tab layout there is no strip and only the first tab shows.
        let mut fixture = setup(&TABS_PROFILE.replace("tab_layout = 'ui/strip.cslayout'\n", ""));
        fixture.ui(0.0, |ui| {
            assert!(ui.id(TABS).is_none());
            let mut preview = Preview::default();
            preview.open(ui, Some(1));
            assert_eq!(preview.tab, Some(0));
        });

        // No tabs: no tab button or marker, the base model and empty cells on page 1 of 1.
        let mut fixture = setup(&TABS_PROFILE.replace(
            &TABS_PROFILE[TABS_PROFILE.find("tabs = [").unwrap()..TABS_PROFILE.find("[ixc.cells").unwrap()],
            "tabs = []\n",
        ));
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, Some(0));
            assert_eq!(preview.tab, None);
            assert!((0..3).all(|index| !shown(ui, TABS, &format!("btn_tab_{index}"))));
            assert!(!shown(ui, TABS, "img_marker"));
            assert!(!shown(ui, PREVIEW, "btn_subtab_0"));
            assert_eq!(names(ui), ["", "", ""]);
            assert_eq!(label(ui, PREVIEW, "text_page"), "1/1");
            assert!(preview.form.is_none() && preview.equipment.is_empty());
        });
    }

    #[test]
    fn ixc_022_entries_filter_by_race_and_nation_sort_and_page() {
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, Some(0));
            // Rows 4 (race 9) and 5 (nation 3) are filtered out; the rest sort by (order, id).
            assert_eq!(names(ui), ["Entry 2", "Entry 3", "Entry 6"]);
            assert_eq!(label(ui, PREVIEW, "str_t0"), "Second text");
            assert_eq!(label(ui, PREVIEW, "str_t1"), "");
            assert_eq!(label(ui, PREVIEW, "text_page"), "1/3");
            preview.input(ui, &click(ui, PREVIEW, "btn_prev"), PREVIEW);
            assert_eq!(label(ui, PREVIEW, "text_page"), "1/3");
            preview.input(ui, &click(ui, PREVIEW, "btn_next"), PREVIEW);
            assert_eq!(names(ui), ["Entry 7", "Entry 8", "Entry 1"]);
            assert_eq!(label(ui, PREVIEW, "str_t0"), "");
            preview.input(ui, &click(ui, PREVIEW, "btn_next"), PREVIEW);
            preview.input(ui, &click(ui, PREVIEW, "btn_next"), PREVIEW);
            assert_eq!(names(ui), ["Entry 9", "Entry 10", ""]);
            assert_eq!(label(ui, PREVIEW, "text_page"), "3/3");
            // A cell without a row (or a resolved icon) shows no item.
            let window = ui.id(PREVIEW).unwrap();
            assert!(ui.core.item(Source::Merchant(window, 2)).is_none());
            assert_eq!(preview.cells.len(), 3);
        });

        // Zero entry slots show page 1 of 1.
        let mut fixture =
            setup(&TABS_PROFILE.replace("entries = ['area_e0', 'area_e1', 'area_e2']", "entries = []"));
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, Some(0));
            assert_eq!(label(ui, PREVIEW, "text_page"), "1/1");
            assert!(preview.cells.is_empty());
        });
    }

    // T-IXC-04 (IXC-022): with six entry cells, 0, 6 and 13 rows show "1/1", "1/1" and "1/3"; the last page of 13
    // holds one entry and the next button stops there.
    #[test]
    fn t_ixc_04_six_cells_page_zero_six_and_thirteen_rows() {
        let profile = TABS_PROFILE.replace(
            "entries = ['area_e0', 'area_e1', 'area_e2']\nentry_names = ['str_n0', 'str_n1', 'str_n2']",
            "entries = ['area_e0', 'area_e1', 'area_e2', 'area_e3', 'area_e4', 'area_e5']\n\
             entry_names = ['str_n0', 'str_n1', 'str_n2', 'str_n3', 'str_n4', 'str_n5']",
        );
        assert_ne!(profile, TABS_PROFILE);
        let six = |ui: &Ui<'_, '_>| {
            ["str_n0", "str_n1", "str_n2", "str_n3", "str_n4", "str_n5"].map(|path| label(ui, PREVIEW, path))
        };
        for (count, pages) in [(0_u32, "1/1"), (6, "1/1"), (13, "1/3")] {
            let mut fixture = setup(&profile);
            let rows: String = (1..=count)
                .map(|id| format!("[[row]]\nid = {id}\ntab = 0\nsub_tab = 0\nitem = 1\nname = \"pv.n{}\"\norder = {id}\n", id.min(12)))
                .collect();
            fixture
                .tables
                .insert(PREVIEW_ITEMS.into(), table(PREVIEW_ITEMS, &rows));
            fixture.ui(0.0, |ui| {
                let mut preview = Preview::default();
                preview.open(ui, Some(0));
                assert_eq!(label(ui, PREVIEW, "text_page"), pages, "{count} rows");
                assert_eq!(preview.cells.len(), 6);
                let filled = six(ui).iter().filter(|name| !name.is_empty()).count();
                assert_eq!(filled, count.min(6) as usize, "{count} rows");
                if count == 13 {
                    for page in ["2/3", "3/3", "3/3"] {
                        preview.input(ui, &click(ui, PREVIEW, "btn_next"), PREVIEW);
                        assert_eq!(label(ui, PREVIEW, "text_page"), page);
                    }
                    assert_eq!(six(ui), ["Entry 12", "", "", "", "", ""].map(String::from));
                } else {
                    preview.input(ui, &click(ui, PREVIEW, "btn_next"), PREVIEW);
                    assert_eq!(label(ui, PREVIEW, "text_page"), "1/1");
                }
            });
        }
    }

    #[test]
    fn ixc_024_form_entry_shows_the_form_look_and_an_item_entry_restarts_from_base_looks() {
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, Some(1));
            preview.input(ui, &press(ui, PREVIEW, "area_e0"), PREVIEW);
            let form = FormLook {
                look: Some(7),
                scale: 1.5,
                keep_animations: false,
                right_hand: Some(21),
                left_hand: None,
            };
            assert_eq!(preview.form, Some(form));
            let own = Appearance {
                face: Some(4),
                hair: Some(5),
            };
            let source = LookSource::Player {
                race_class_look: Some(2),
                appearance: own,
                form: None,
            };
            let request = preview.model(ui.data.profile, source, [0, 0, 10, 10]).unwrap();
            assert_eq!(
                request.dressing.source,
                LookSource::Player {
                    race_class_look: Some(2),
                    appearance: Appearance::default(),
                    form: Some(form),
                }
            );
            assert!(request.dressing.equipment.is_empty());
            // Pressing an item entry afterwards starts again from the base looks.
            preview.input(ui, &click(ui, TABS, "btn_tab_0"), TABS);
            preview.input(ui, &press(ui, PREVIEW, "area_e0"), PREVIEW);
            assert_eq!(preview.form, None);
            let request = preview.model(ui.data.profile, source, [0, 0, 10, 10]).unwrap();
            assert_eq!(request.dressing.source, source);
        });
    }

    #[test]
    fn ixc_026_store_button_runs_its_hud_action_or_hides() {
        let profile = format!(
            "{TABS_PROFILE}[ixc.preview.store_action]\naction = 'emote'\narg = 67\nconfirm = 'pv.sub0'\n"
        );
        let mut fixture = setup(&profile);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, None);
            assert!(shown(ui, PREVIEW, "btn_store"));
            preview.input(ui, &click(ui, PREVIEW, "btn_store"), PREVIEW);
            assert!(matches!(
                ui.effects.as_slice(),
                [Effect::HudAction(action)] if action.action == Action::Emote
                    && action.arg == Some(ActionArgument::Emote(67))
                    && action.confirm.as_deref() == Some("pv.sub0")
            ));
        });
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            preview.open(ui, None);
            assert!(
                ui.control(PREVIEW, "btn_store")
                    .is_none_or(|_| !shown(ui, PREVIEW, "btn_store"))
            );
            assert!(ui.effects.is_empty());
        });
    }

    #[test]
    fn ixc_027_close_button_in_either_window_and_escape_hide_the_preview() {
        let mut fixture = setup(TABS_PROFILE);
        fixture.ui(0.0, |ui| {
            let mut preview = Preview::default();
            for (window, frame) in [
                (PREVIEW, click(ui, PREVIEW, "btn_close")),
                (TABS, click(ui, TABS, "btn_close")),
                (PREVIEW, escape()),
            ] {
                preview.open(ui, None);
                assert!(ui.visible(PREVIEW) && ui.visible(TABS));
                preview.input(ui, &frame, window);
                assert!(!ui.visible(PREVIEW) && !ui.visible(TABS), "{window}");
            }
            assert!(ui.effects.is_empty());
        });
    }
}
