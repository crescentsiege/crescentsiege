//! The item showcase (IXC-030 to IXC-033): a short, display-only reveal of one item.

use std::collections::BTreeMap;

use cs_profile::{Profile, engine::items_ui::CellRole};
use cs_ui::{
    controls::Controls,
    draw::UiDrawList,
    input::CursorPosition,
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use crate::{
    items::{
        core::{Cell, Core, Data, Source},
        tooltip::{Kind, WindowFields},
    },
    session::messages::{ItemDetail, ItemInst, ServerMessage},
};

use super::{
    merchant_ui::{Hovered, Ui, item_name},
    paths,
};

pub(super) const NAME: &str = "showcase";
const ICON: &str = "area_icon";

#[derive(Debug)]
struct Reveal {
    item: ItemInst,
    text: Option<ItemDetail>,
    /// When the window shows: the arrival time plus the message's delay.
    at: f64,
    shown: bool,
}

#[derive(Debug, Default)]
pub(super) struct Showcase {
    reveal: Option<Reveal>,
    /// The bound `area_icon` while the window shows.
    cell: Option<Cell>,
}

impl Showcase {
    pub(super) fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        let ServerMessage::ItemShowcase {
            item,
            durability,
            delay,
            text,
        } = message
        else {
            return false;
        };
        // IXC-002: a showcase for a missing window is ignored.
        if ui.id(NAME).is_none() {
            return true;
        }
        // IXC-030: a second showcase replaces a waiting or showing one.
        self.clear(ui);
        let durability = durability.unwrap_or_else(|| {
            ui.data
                .item(*item)
                .and_then(|view| view.get("durability_max"))
                .and_then(|value| value.as_u32())
                .unwrap_or(0)
        });
        self.reveal = Some(Reveal {
            item: ItemInst {
                item: *item,
                count: 1,
                state: 0,
                serial: 0,
                durability,
                expires: None,
                props: Vec::new(),
            },
            text: text.clone(),
            at: ui.now + f64::from(*delay).max(0.0),
            shown: false,
        });
        self.reconcile(ui);
        true
    }

    /// Shows a waiting reveal once its delay has passed and hides a finished one.
    pub(super) fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(reveal) = self.reveal.as_mut() else {
            return;
        };
        let Some(window) = ui.id(NAME) else {
            self.reveal = None;
            self.cell = None;
            return;
        };
        if !reveal.shown {
            if ui.now < reveal.at {
                return;
            }
            reveal.shown = true;
            self.present(ui, window);
        } else if !ui.windows.window(window).is_some_and(|window| window.visible()) {
            // Hidden from outside (hide-all, a screen change): the reveal ends.
            self.clear(ui);
            return;
        }
        let [fade_in, hold, fade_out] = times(ui.data.profile);
        if self
            .reveal
            .as_ref()
            .is_some_and(|reveal| ui.now >= reveal.at + fade_in + hold + fade_out)
        {
            self.clear(ui);
        }
    }

    fn present(&mut self, ui: &mut Ui<'_, '_>, window: WindowId) {
        let Some(reveal) = self.reveal.as_ref() else {
            return;
        };
        // IXC-030: the supplied text (its own string ID and arguments), else the item's display name.
        let name = match &reveal.text {
            Some(detail) => ui.data.detail_text(detail),
            None => item_name(ui, reveal.item.item),
        };
        let controls: Vec<String> = paths(ui.data.profile.get("ixc.showcase.name_controls"), None)
            .map(str::to_owned)
            .collect();
        for path in &controls {
            ui.set_text(NAME, path, name.clone());
        }
        // A missing `area_icon` leaves the icon and its hover out (IXC-001).
        self.cell = ui.control(NAME, ICON).map(|node| Cell {
            window,
            node,
            count: None,
            role: CellRole::Copy,
            source: Source::Merchant(window, 0),
        });
        let icons = if self.cell.is_some() {
            BTreeMap::from([(0, reveal.item.clone())])
        } else {
            BTreeMap::new()
        };
        ui.core.set_merchant_icons(window, icons);
        // IXC-033: display-only; it never takes the focus or input, so Escape does not reach it.
        ui.windows.show_passive(window);
    }

    fn clear(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some(window) = ui.id(NAME) {
            ui.windows.hide_immediately(window);
            ui.core.set_merchant_icons(window, BTreeMap::new());
        }
        self.reveal = None;
        self.cell = None;
    }

    pub(super) fn window(&self) -> Option<WindowId> {
        self.cell.as_ref().map(|cell| cell.window)
    }

    /// IXC-031: the alpha at `now`, or None before the window shows.
    pub(super) fn alpha(&self, profile: &Profile, now: f64) -> Option<f64> {
        let reveal = self.reveal.as_ref().filter(|reveal| reveal.shown)?;
        Some(fade(times(profile), now - reveal.at))
    }

    /// IXC-032: hovering `area_icon` shows the item with tooltip context `showcase`.
    pub(super) fn hover(
        &self,
        core: &Core,
        ui: &WindowManager,
        owner: WindowId,
        point: CursorPosition,
    ) -> Option<Hovered> {
        let cell = self.cell.as_ref().filter(|cell| cell.window == owner)?;
        let window = ui.window(owner).filter(|window| window.visible())?;
        (window.tree.is_visible(cell.node)
            && window
                .tree
                .node(cell.node)
                .is_some_and(|node| node.hit_test(point)))
        .then_some(())?;
        Some(Hovered {
            item: core.item(cell.source)?,
            kind: Kind::Showcase,
            fields: WindowFields::default(),
            lifetime: 0,
        })
    }

    /// Draws the window and its icon with the fade alpha applied (IXC-031).
    pub(super) fn draw(
        &self,
        view: (&Core, &WindowManager, &Data<'_>, f64),
        controls: &mut Controls,
        tree: &UiTree,
        list: &mut UiDrawList,
    ) -> Option<Result<(), cs_ui::text::TextError>> {
        let (core, windows, data, now) = view;
        let root = tree.root()?;
        let alpha = self.alpha(data.profile, now).unwrap_or(0.0);
        let start = list.quads.len();
        Some((|| {
            controls.draw_control_tree(tree, root, &[], list)?;
            if let Some(cell) = &self.cell {
                core.draw_cell(windows, data, cell, list);
            }
            apply_alpha(list, start, alpha);
            Ok(())
        })())
    }
}

fn times(profile: &Profile) -> [f64; 3] {
    [("fade_in", 0.5), ("hold", 3.0), ("fade_out", 0.5)].map(|(key, default)| {
        profile
            .float(&format!("ixc.showcase.{key}"))
            .unwrap_or(default)
            .max(0.0)
    })
}

/// IXC-031: 0 → 1 over `fade_in`, 1 for `hold`, 1 → 0 over `fade_out`; a zero-length fade jumps to its end.
fn fade([fade_in, hold, fade_out]: [f64; 3], age: f64) -> f64 {
    if age < 0.0 {
        0.0
    } else if age < fade_in {
        age / fade_in
    } else if age < fade_in + hold {
        1.0
    } else if age < fade_in + hold + fade_out {
        1.0 - (age - fade_in - hold) / fade_out
    } else {
        0.0
    }
}

/// Images take the alpha as a factor of their colour, strings (glyph quads) as their colour's alpha.
fn apply_alpha(list: &mut UiDrawList, start: usize, alpha: f64) {
    for quad in list.quads.iter_mut().skip(start) {
        let [a, r, g, b] = quad.colour.to_be_bytes();
        let a = (f64::from(a) * alpha.clamp(0.0, 1.0)).round() as u8;
        quad.colour = u32::from_be_bytes([a, r, g, b]);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cs_formats::font::roles;
    use cs_ui::{
        draw::{UiQuad, UiTexture},
        text::TextEngine,
    };

    use super::*;
    use crate::{
        m13::{
            merchant_ui::Merchants,
            tests::{Fixture, escape, label},
        },
        session::messages::ItemDetail,
    };

    const CONTROLS: &[&str] = &["area_icon", "str_text", "str_shadow", "img_glow", "str_other"];

    fn setup(profile: &str) -> Fixture {
        let profile = profile.to_owned();
        let mut fixture = Fixture::new(&[(NAME, CONTROLS)], move |source| {
            source.insert("profile/ui/item_extras.toml", profile.as_str());
        });
        fixture.strings(
            "sc",
            "\"sc.lantern\"='Bright Lantern'\n\"sc.reveal\"='{who} found {what}'\n",
        );
        fixture.items(
            "[[row]]\nid = 18\nname = 'sc.lantern'\nicon = 'icons/lantern.ktx2'\ncategory = 'armour'\ndurability_max = 40\n",
        );
        fixture
    }

    const PROFILE: &str = "[ixc.showcase]\nname_controls = ['str_shadow', 'str_text']\nfade_in = 0.5\nhold = 1.0\nfade_out = 0.25\n";

    fn reveal(item: u32, durability: Option<u32>, delay: f32, text: Option<ItemDetail>) -> ServerMessage {
        ServerMessage::ItemShowcase {
            item,
            durability,
            delay,
            text,
        }
    }

    fn shown(ui: &Ui<'_, '_>) -> bool {
        ui.id(NAME)
            .and_then(|id| ui.windows.window(id))
            .is_some_and(|window| window.visible())
    }

    fn icon(ui: &Ui<'_, '_>) -> Option<ItemInst> {
        ui.core.item(Source::Merchant(ui.id(NAME)?, 0))
    }

    fn centre(ui: &Ui<'_, '_>, path: &str) -> CursorPosition {
        let [l, t, r, b] = ui.layout_rect(NAME, path).unwrap();
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        }
    }

    #[test]
    fn t_ixc_05_ixc_030_showcase_waits_its_delay_then_shows_the_icon_durability_and_name() {
        let mut fixture = setup(PROFILE);
        let mut showcase = Showcase::default();
        fixture.ui(10.0, |ui| {
            assert!(showcase.observe(ui, &reveal(18, Some(9), 0.75, None)));
            assert!(!shown(ui) && icon(ui).is_none());
            assert_eq!(label(ui, NAME, "str_text"), "");
        });
        fixture.ui(10.5, |ui| {
            showcase.reconcile(ui);
            assert!(!shown(ui));
        });
        fixture.ui(10.75, |ui| {
            showcase.reconcile(ui);
            assert!(shown(ui));
            // The icon carries the given durability; every name control gets the display name.
            let item = icon(ui).unwrap();
            assert_eq!((item.item, item.durability), (18, 9));
            assert_eq!(label(ui, NAME, "str_text"), "Bright Lantern");
            assert_eq!(label(ui, NAME, "str_shadow"), "Bright Lantern");
            // A text control not listed in `name_controls` keeps its own text.
            let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
            assert_eq!(tree.node(tree.find(["str_other"]).unwrap()).unwrap().text, None);
            // Without a durability the icon shows the item's maximum.
            showcase.observe(ui, &reveal(18, None, 0.0, None));
            assert!(shown(ui));
            assert_eq!(icon(ui).unwrap().durability, 40);
            // A supplied text replaces the name, with its own string ID and arguments.
            let text = ItemDetail {
                text: "sc.reveal".parse().unwrap(),
                args: vec!["Wren".into(), "a prize".into()],
            };
            showcase.observe(ui, &reveal(18, None, 0.0, Some(text)));
            assert_eq!(label(ui, NAME, "str_text"), "Wren found a prize");
            assert_eq!(label(ui, NAME, "str_shadow"), "Wren found a prize");
        });

        // No name controls: no lettering, but the icon, hover and timing stay.
        let mut fixture = setup("[ixc.showcase]\nname_controls = []\n");
        let mut showcase = Showcase::default();
        fixture.ui(0.0, |ui| {
            showcase.observe(ui, &reveal(18, Some(3), 0.0, None));
            assert!(shown(ui));
            let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
            for name in ["str_text", "str_shadow"] {
                assert_eq!(
                    tree.node(tree.find([name]).unwrap()).unwrap().text,
                    None,
                    "{name}"
                );
            }
            assert_eq!(icon(ui).unwrap().durability, 3);
            let point = centre(ui, "area_icon");
            assert!(
                showcase
                    .hover(ui.core, ui.windows, ui.id(NAME).unwrap(), point)
                    .is_some()
            );
            assert_eq!(showcase.alpha(ui.data.profile, 0.25), Some(0.5));
        });
        // Default keys: 0.5 s in, 3 s held, 0.5 s out.
        fixture.ui(3.99, |ui| {
            showcase.reconcile(ui);
            assert!(shown(ui));
        });
        fixture.ui(4.0, |ui| {
            showcase.reconcile(ui);
            assert!(!shown(ui) && icon(ui).is_none());
        });
    }

    #[test]
    fn t_ixc_05_ixc_030_a_second_showcase_replaces_a_waiting_or_shown_one() {
        let mut fixture = setup(PROFILE);
        let mut showcase = Showcase::default();
        fixture.ui(0.0, |ui| {
            showcase.observe(ui, &reveal(18, Some(1), 1.0, None));
            // A replacement while waiting: only the second one shows, after its own delay.
            showcase.observe(ui, &reveal(18, Some(2), 2.0, None));
        });
        fixture.ui(1.5, |ui| {
            showcase.reconcile(ui);
            assert!(!shown(ui));
        });
        fixture.ui(2.0, |ui| {
            showcase.reconcile(ui);
            assert!(shown(ui));
            assert_eq!(icon(ui).unwrap().durability, 2);
            assert_eq!(showcase.alpha(ui.data.profile, 2.25), Some(0.5));
        });
        fixture.ui(2.6, |ui| {
            // A replacement while shown hides it at once and waits for the new delay.
            showcase.observe(ui, &reveal(18, Some(3), 0.5, None));
            assert!(!shown(ui) && icon(ui).is_none());
            assert_eq!(showcase.alpha(ui.data.profile, 2.6), None);
        });
        fixture.ui(3.1, |ui| {
            showcase.reconcile(ui);
            assert!(shown(ui));
            assert_eq!(icon(ui).unwrap().durability, 3);
            assert_eq!(showcase.alpha(ui.data.profile, 3.1), Some(0.0));
        });
    }

    #[test]
    fn t_ixc_05_ixc_031_alpha_rises_holds_falls_and_the_window_hides() {
        let mut fixture = setup(PROFILE);
        let mut showcase = Showcase::default();
        fixture.ui(10.0, |ui| {
            showcase.observe(ui, &reveal(18, None, 0.5, None));
            assert_eq!(showcase.alpha(ui.data.profile, 10.0), None);
        });
        fixture.ui(10.5, |ui| {
            showcase.reconcile(ui);
            let alpha = |now| showcase.alpha(ui.data.profile, now).unwrap();
            // fade_in 0.5, hold 1, fade_out 0.25, timed from the moment it shows.
            for (now, expected) in [
                (10.5, 0.0),
                (10.625, 0.25),
                (10.75, 0.5),
                (11.0, 1.0),
                (11.9, 1.0),
                (12.0, 1.0),
                (12.125, 0.5),
                (12.2, 0.2),
            ] {
                assert!((alpha(now) - expected).abs() < 1e-9, "{now}: {}", alpha(now));
            }
        });
        fixture.ui(12.2, |ui| {
            showcase.reconcile(ui);
            assert!(shown(ui));
        });
        fixture.ui(12.25, |ui| {
            showcase.reconcile(ui);
            assert!(!shown(ui));
            assert_eq!(showcase.alpha(ui.data.profile, 12.25), None);
        });
        // Zero-length fades reach their end points at once.
        assert_eq!(fade([0.0, 1.0, 0.0], 0.0), 1.0);
        assert_eq!(fade([0.0, 1.0, 0.0], 0.999), 1.0);
        assert_eq!(fade([0.0, 1.0, 0.0], 1.0), 0.0);
    }

    #[test]
    fn t_ixc_05_ixc_031_drawing_applies_the_alpha_to_images_and_strings()
    -> Result<(), Box<dyn std::error::Error>> {
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'")?;
        let mut controls = Controls::new(
            TextEngine::new(font_roles, |_| Some(font.clone()))?,
            Default::default(),
        );
        let mut fixture = setup(PROFILE);
        let mut showcase = Showcase::default();
        fixture.ui(0.0, |ui| -> Result<(), Box<dyn std::error::Error>> {
            showcase.observe(ui, &reveal(18, None, 0.0, None));
            let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
            let draw = |now, controls: &mut Controls| -> Result<Vec<UiQuad>, Box<dyn std::error::Error>> {
                let mut list = UiDrawList::default();
                let view = (&*ui.core, &*ui.windows, &ui.data, now);
                showcase.draw(view, controls, tree, &mut list).unwrap()?;
                Ok(list.quads)
            };
            // Halfway through the fade-in every quad has half its alpha.
            let quads = draw(0.25, &mut controls)?;
            assert!(
                quads
                    .iter()
                    .any(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            );
            assert!(
                quads
                    .iter()
                    .any(|quad| quad.texture.asset_id() == Some("icons/lantern.ktx2"))
            );
            assert!(quads.iter().all(|quad| quad.colour >> 24 == 128), "{quads:?}");
            // Held: full alpha.
            let quads = draw(1.0, &mut controls)?;
            assert!(quads.iter().all(|quad| quad.colour >> 24 == 255));
            Ok(())
        })?;
        // Images take the alpha as a factor of their colour.
        let mut list = UiDrawList::default();
        for colour in [0xff11_2233, 0x80ff_ffff] {
            list.quads.push(UiQuad {
                texture: UiTexture::SolidTriangle,
                rect: [0.0; 4],
                uv: [0.0; 4],
                colour,
                filter: cs_ui::draw::UiFilter::Point,
            });
        }
        apply_alpha(&mut list, 1, 0.5);
        assert_eq!(
            list.quads.iter().map(|quad| quad.colour).collect::<Vec<_>>(),
            [0xff11_2233, 0x40ff_ffff]
        );
        Ok(())
    }

    #[test]
    fn t_ixc_05_ixc_032_hovering_the_icon_shows_the_showcase_tooltip() {
        let mut fixture = setup(PROFILE);
        fixture.ui(0.0, |ui| {
            let mut merchants = Merchants::new(ui.data.profile);
            let point = centre(ui, "area_icon");
            assert!(merchants.hover(ui.core, ui.windows, point).is_none());
            merchants.showcase.observe(ui, &reveal(18, Some(9), 0.0, None));
            let id = ui.id(NAME).unwrap();
            // The window is display-only, yet its icon takes the hover.
            assert!(!ui.windows.window(id).unwrap().accepts_input());
            let (owner, hovered) = merchants.hover(ui.core, ui.windows, point).unwrap();
            assert_eq!(owner, id);
            assert_eq!(hovered.kind, Kind::Showcase);
            assert_eq!(hovered.kind.name(), "showcase");
            assert_eq!((hovered.item.item, hovered.item.durability), (18, 9));
            // Elsewhere in the window there is nothing to describe.
            assert!(
                merchants
                    .hover(ui.core, ui.windows, centre(ui, "str_text"))
                    .is_none()
            );
        });
        // Once the showcase hides, the icon no longer hovers.
        fixture.ui(20.0, |ui| {
            let mut merchants = Merchants::new(ui.data.profile);
            merchants.showcase.observe(ui, &reveal(18, Some(9), 0.0, None));
            let point = centre(ui, "area_icon");
            ui.now = 21.75;
            merchants.showcase.reconcile(ui);
            assert!(!shown(ui));
            assert!(merchants.hover(ui.core, ui.windows, point).is_none());
        });
    }

    #[test]
    fn ixc_033_the_showcase_takes_no_input_or_focus_and_ignores_escape() {
        use std::time::Duration;

        use cs_formats::layout::Rect;
        use cs_ui::{
            CursorShape, ImePurpose, UiPlatform, UiRuntime, input::InputSampler, windows::WindowManager,
        };

        struct Platform;
        impl UiPlatform for Platform {
            fn set_ime_allowed(&mut self, _allowed: bool) {}
            fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
            fn set_ime_cursor_area(&mut self, _rect: Rect) {}
            fn clipboard_text(&mut self) -> Option<String> {
                None
            }
            fn set_clipboard_text(&mut self, _text: &str) {}
            fn set_cursor_shape(&mut self, _shape: CursorShape) {}
        }

        let mut fixture = setup(PROFILE);
        fixture.ui(0.0, |ui| {
            let mut showcase = Showcase::default();
            showcase.observe(ui, &reveal(18, None, 0.0, None));
            let id = ui.id(NAME).unwrap();
            assert!(shown(ui));
            // Display-only: no input, never the focus, not a pointer target of the item windows.
            assert!(!ui.windows.window(id).unwrap().accepts_input());
            ui.windows.focus(id);
            assert_ne!(ui.windows.focused(), Some(id));
            assert_ne!(ui.windows.focused_target(), Some(id));
            let point = centre(ui, "area_icon");
            assert_eq!(crate::items::core::window_at(ui.windows, point, |_| true), None);

            // Through the UI's own frame: a click on the icon and Escape neither reach nor close it.
            let empty = cs_formats::layout::registry::read(b"").unwrap();
            let spare = WindowManager::new(empty, [640, 480], Default::default()).unwrap();
            let mut runtime = UiRuntime::new(
                std::mem::replace(ui.windows, spare),
                InputSampler::new(Duration::from_millis(500), InputSampler::DEFAULT_DOUBLE_CLICK_PX),
            );
            let mut input = escape().input;
            input.cursor = Some(point);
            input.left = cs_ui::input::MouseButtonState {
                press: true,
                held: true,
                ..Default::default()
            };
            let frame = runtime.frame_sampled(input, Duration::ZERO, &mut Platform, &mut ());
            assert!(!frame.mouse_used);
            assert!(frame.events.is_empty(), "{:?}", frame.events);
            assert!(runtime.windows.window(id).unwrap().visible());
            *ui.windows = runtime.windows;
            showcase.reconcile(ui);
            assert!(shown(ui));
            assert!(ui.effects.is_empty());
        });
    }

    #[test]
    fn ixc_002_a_showcase_for_a_missing_window_is_ignored() {
        let mut fixture = Fixture::new(&[], |_| {});
        let mut showcase = Showcase::default();
        fixture.ui(0.0, |ui| {
            assert!(showcase.observe(ui, &reveal(18, Some(9), 0.0, None)));
            assert!(showcase.reveal.is_none() && showcase.cell.is_none());
            showcase.reconcile(ui);
            assert!(ui.id(NAME).is_none() && ui.effects.is_empty());
        });
    }
}
