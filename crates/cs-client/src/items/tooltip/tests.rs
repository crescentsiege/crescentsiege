use std::{hint::black_box, time::Instant};

use cs_formats::{
    layout::{self, registry},
    strings::{self, Catalog},
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_profile::{
    MANIFEST_ID, MemorySource,
    engine::{engine_tables, items::ItemProfile, items_ui::layouts::Layouts, profile_schema},
};
use cs_ui::{placement::UiScale, text::TextEngine};

use crate::{
    front::messages::CharacterState,
    items::{inventory::Inventory, loot::Loot},
    session::messages::{ItemSlot, ServerMessage},
};

use super::*;

const ITEM: u32 = 91;
const WORN: Pos = Pos { area: 0, index: 2 };
const BAG: Pos = Pos { area: 1, index: 0 };

struct Fixture {
    character: CharacterState,
    catalog: Catalog,
    profile: ItemProfile,
    tables: BTreeMap<String, cs_formats::table::Table>,
    settings: Settings,
    rows: Rows,
    formats: BTreeMap<String, Formatter>,
}

impl Fixture {
    fn new(rows: &str) -> Self {
        Self::with_seal_rows(rows, None)
    }

    fn with_seal_rows(rows: &str, seal: Option<&str>) -> Self {
        Self::load(rows, seal, None)
    }

    /// A fixture whose profile also carries the `item_services` table `services` (IWN-086).
    fn with_services(rows: &str, services: &str) -> Self {
        Self::load(rows, None, Some(services))
    }

    fn load(rows: &str, seal: Option<&str>, services: Option<&str>) -> Self {
        let definitions = engine_tables().unwrap();
        let mut items = TableBuilder::new(definitions.get("items").unwrap());
        items.push_row(
            RowInput::new(())
                .with("id", ITEM)
                .with("name", "items.test_name")
                .with("category", "armour"),
        );
        let mut slots = TableBuilder::new(definitions.get("equipment_slots").unwrap());
        slots.push_row(
            RowInput::new(())
                .with("id", 2u32)
                .with("key", "badge")
                .with("role", "other"),
        );
        let items = items.finish(&NoResolver).unwrap();
        let slots = slots.finish(&NoResolver).unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='tooltip-test'\nversion='1.0.0'\nprofile_api='3.0'",
            )
            .with(
                "strings/en/items.toml",
                "'items.cannot_equip'='Cannot equip'
'items.destroy_confirm'='Destroy?'
'items.count.quantity'='Quantity'
",
            )
            .with("profile/ui/items.toml", rows)
            .with("tables/items.cstbl", items.bytes())
            .with("tables/equipment_slots.cstbl", slots.bytes());
        let source = if let Some(seal) = seal {
            source.with(
                MANIFEST_ID,
                "name='tooltip-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['item_extras_ui']",
            )
            .with("profile/ui/item_extras.toml", seal)
        } else {
            source
        };
        let services = services.map(|services| {
            cs_formats::table::compile_with_schema(
                definitions.get("item_services").unwrap(),
                "tables/item_services.toml",
                services.as_bytes(),
                &NoResolver,
                &cs_formats::table::SourceOptions::default(),
            )
            .unwrap()
            .bytes
        });
        let source = if let Some(services) = &services {
            source
                .with(
                    MANIFEST_ID,
                    "name='tooltip-test'\nversion='1.0.0'\nprofile_api='3.0'",
                )
                .with(cs_profile::compiled_table_id("item_services"), services.clone())
        } else {
            source
        };
        let profile = ItemProfile::load(&source, &profile_schema().unwrap(), &definitions).unwrap();
        let mut tables = BTreeMap::from([
            (
                "items".into(),
                profile.profile().tables().open("items", items.bytes()).unwrap(),
            ),
            (
                "equipment_slots".into(),
                profile
                    .profile()
                    .tables()
                    .open("equipment_slots", slots.bytes())
                    .unwrap(),
            ),
        ]);
        if let Some(services) = &services {
            tables.insert(
                "item_services".into(),
                profile
                    .profile()
                    .tables()
                    .open("item_services", services)
                    .unwrap(),
            );
        }
        let mut catalog = Catalog::new("en").unwrap();
        for (language, bonus) in [
            ("en", "Bonus {value:int:grouped}"),
            ("fr-ca", "Prime {value:int:grouped}"),
        ] {
            let content = format!(
                "'items.bonus'={bonus:?}\n'items.detail'='Last'\n'items.test_name'='Test armour'\n'items.extra_name'='{language}'\n'items.test_race'='Sample Race'\n'items.test_class'='Sample Class'\n'items.attack_power'='Attack Power : {{value:int}}'\n'items.required_dex'='Required Dexterity : {{value:int}} '\n'items.repair.price'='Price {{repair_price}}'\n"
            );
            let table = strings::parse_source(language, "items", content.as_bytes()).unwrap();
            let bytes = strings::write(&table).unwrap();
            catalog
                .insert(&strings::asset_path(language, "items").unwrap(), bytes)
                .unwrap();
        }
        use crate::session::messages::CharState;
        let character = CharacterState::from(CharState {
            id: 1,
            name: "Test viewer".into(),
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
        });
        Self {
            character,
            settings: Settings::from_profile(profile.profile()),
            rows: Rows::from_profile(profile.profile()),
            formats: BTreeMap::new(),
            profile,
            tables,
            catalog,
        }
    }
}

fn entry(pos: Pos, serial: u64) -> ItemSlot {
    ItemSlot {
        pos,
        inst: ItemInst {
            serial,
            item: ITEM,
            count: 1,
            durability: 25,
            state: 0,
            expires: None,
            props: vec![],
        },
    }
}

fn extra(text: &str, arg: Option<RuleArgument>) -> ExtraLine {
    ExtraLine {
        text: text.parse().unwrap(),
        args: arg.map(|arg| [("value".into(), arg)].into()).unwrap_or_default(),
        colour: 0xff23_4567,
        style: "body".into(),
        align: Align::Left,
    }
}

// T-IWN-06: inject the rule at the same call site as the production default.
#[test]
fn t_iwn_06_extra_uses_instance_identity_language_and_tail_order() {
    let repeated = (0..60).map(|n| format!("Body {n}")).collect::<Vec<_>>().join("|");
    let mut fixture = Fixture::new(&format!(
        r#"
[tooltip]
lines = [
    {{rule=true, when='ctx = inventory'}},
    {{text={repeated:?}, split=true}},
    {{rule=true, tail=true, when='ctx = inventory', part='line25'}},
    {{text='items.detail', tail=true}},
]
"#
    ));
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let mut sources = source::Sources::default();
    let mut carried = Carried::default();
    sources.observe(
        &mut carried,
        &ServerMessage::Inventory {
            money: 0,
            weight: 0,
            capacity: 0,
            areas: vec![],
            slots: vec![entry(BAG, 19), entry(WORN, 18)],
        },
    );
    let inventory = Inventory::default();
    let view = source::View {
        sources: &sources,
        carried: &carried,
        data,
        inventory: &inventory,
        loot: &Loot::default(),
        prices: None,
    };
    let registry = registry::read(b"[inventory]\nlayout='ui/inv'").unwrap();
    let mut ui = WindowManager::new(registry.clone(), [100, 100], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inv".into(),
        layout::read(
            br#"
format=1
design_size=[1024,768]
[root]
kind='window'
rect=[0,0,100,100]
[[root.children]]
id='inv_worn_2'
kind='area'
area_kind='cells'
rect=[0,0,40,40]
[[root.children]]
id='inv_bag_0'
kind='area'
area_kind='cells'
rect=[50,0,90,40]
"#,
        )
        .unwrap(),
    );
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let id = windows.id("inventory").unwrap();
    ui.show(id, true);

    for (language, point, pos, worn, prefix) in [
        ("en", CursorPosition { x: 20., y: 20. }, WORN, true, "Bonus"),
        ("fr-ca", CursorPosition { x: 70., y: 20. }, BAG, false, "Prime"),
    ] {
        let hovered = view
            .hover_on_page(
                &windows,
                &ui,
                (id, &[], &[]),
                point,
                &[],
                source::Pages::default(),
            )
            .unwrap();
        let mut composer = Composer {
            strings: Strings {
                text: Text {
                    profile: fixture.profile.profile(),
                    catalog: &fixture.catalog,
                    language,
                },
                formats: &mut fixture.formats,
            },
            settings: &fixture.settings,
            rows: &fixture.rows,
            body_limit: None,
            money_items: &[],
            extras_at: None,
        };
        let mut parts = Vec::new();
        let lines = composer.hovered(&hovered, &view, &player, (0, None), |item, context, part| {
            // IWN-051 (Q-1038): each rule row passes its own `part`.
            parts.push(part.to_owned());
            assert_eq!(context.worn, worn);
            assert_eq!(context.pos, Some(pos));
            assert_eq!(context.kind, Kind::Inventory);
            assert_eq!(context.player.name, "Test viewer");
            assert_eq!(
                context
                    .player
                    .equipment
                    .get("badge")
                    .unwrap()
                    .instance
                    .unwrap()
                    .serial,
                18
            );
            assert_eq!(item.instance.unwrap().serial, if worn { 18 } else { 19 });
            assert_eq!(context.window.buy_price, None);
            vec![
                extra("items.bonus", Some(RuleArgument::Integer(1234))),
                extra("items.extra_name", None),
            ]
        });
        assert_eq!(parts, ["", "line25"]);
        assert_eq!(lines.len(), 40);
        assert_eq!(
            lines[0].text,
            if language == "en" {
                format!("{prefix} 1,234")
            } else {
                format!("{prefix} 1\u{a0}234")
            }
        );
        assert_eq!(lines[0].colour, 0xff23_4567);
        assert_eq!(lines[0].align, Align::Left);
        assert_eq!(lines[1].text, language);
        assert_eq!(lines[36].text, "Body 34");
        assert_eq!(lines[37], lines[0]);
        assert_eq!(lines[38], lines[1]);
        assert_eq!(lines[39].text, "Last");
        assert!(
            ExtraRule::new(None, &mut ExtraCache::default())
                .tooltip_extra(
                    hovered.item,
                    &RuleContext {
                        kind: hovered.kind,
                        pos: hovered.pos,
                        worn: hovered.worn,
                        player: RulePlayer {
                            name: &player.character.summary.name,
                            values: &player,
                            equipment: view.equipment(&[])
                        },
                        window: &hovered.fields,
                    },
                    "",
                )
                .is_empty()
        );
    }
}

/// IWN-051: a line break in a row's formatted text starts a new tooltip line, with or without `split`; `split` also
/// breaks at `|`. Each part keeps the row's colour, style and alignment.
#[test]
fn iwn_051_line_breaks_in_a_row_start_new_lines() {
    let mut fixture = Fixture::new(
        r#"
[tooltip]
lines=[
    {text="One\nTwo", style='title', align='left'},
    {text="*A\r\nB|C*", split=true, align='centre'},
]
"#,
    );
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let listing = entry(BAG, 1);
    let item = data.item(&listing.inst);
    let window = WindowFields::default();
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile: fixture.profile.profile(),
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let ctx = ItemContext {
        item,
        kind: Kind::Inventory,
        window: &window,
        player: &player,
        now: 0,
    };
    let lines = composer.item(&ctx, None, |_, _| vec![]);
    assert_eq!(
        lines
            .iter()
            .map(|line| (line.text.as_str(), line.style.as_str(), line.align))
            .collect::<Vec<_>>(),
        [
            ("One", "title", Align::Left),
            ("Two", "title", Align::Left),
            ("*A", "body", Align::Centre),
            ("B", "body", Align::Centre),
            ("C*", "body", Align::Centre),
        ]
    );
}

/// IWN-051, IWN-053: a centred description whose text holds line breaks paints one centred line per part,
/// stacked under the name, and the box is as wide as the longest part plus `tooltip.pad_width`; every line
/// ends at the box's right edge − 8.
#[test]
fn iwn_053_description_lines_are_centred_in_a_box_sized_by_the_longest_line() {
    let mut fixture = Fixture::new(
        r#"
[tooltip]
lines=[
    {text='{name}', style='title'},
    {text="A short first line\nthen a much longer second line of the text\nand a third", tail=true},
]
"#,
    );
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let listing = entry(BAG, 1);
    let window = WindowFields::default();
    let ctx = ItemContext {
        item: data.item(&listing.inst),
        kind: Kind::Inventory,
        window: &window,
        player: &player,
        now: 0,
    };
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile: fixture.profile.profile(),
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let lines = composer.item(&ctx, None, |_, _| vec![]);

    let registry = registry_for(&["item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [1024, 768], UiScale::default()).unwrap();
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |_| None),
        1,
        &registry,
    );
    super::layout::Layout::default().paint(
        &windows,
        &mut ui,
        &mut Mono,
        Presentation {
            settings: &fixture.settings,
            rows: &fixture.rows,
            text: composer.strings.text,
        },
        CursorPosition { x: 60., y: 60. },
        lines,
    );

    let info = ui.window(windows.id("item_info").unwrap()).unwrap();
    assert!(info.visible());
    let tree = &info.tree;
    let node = |id: &str| tree.node(windows.control(&ui, "item_info", id).unwrap()).unwrap();
    let shown: Vec<_> = (0..LINE_COUNT)
        .map(|index| node(&format!("string_{index}")))
        .filter(|node| !node.hidden)
        .map(|node| {
            let layout::NodeKind::Text(text) = &node.kind else {
                panic!("item_info lines are texts");
            };
            (node.text.clone().unwrap(), text.align, node.rect)
        })
        .collect();
    let longest = "then a much longer second line of the text";
    assert_eq!(
        shown
            .iter()
            .map(|(text, align, _)| (text.as_str(), *align))
            .collect::<Vec<_>>(),
        [
            ("Test armour", layout::HorizontalAlign::Centre),
            ("A short first line", layout::HorizontalAlign::Centre),
            (longest, layout::HorizontalAlign::Centre),
            ("and a third", layout::HorizontalAlign::Centre),
        ]
    );
    // Mono measures 6 px per character; the default pad width is 42. The cursor leaves room on the right, so
    // the box starts at cursor x + 2 + the 26 px offset.
    let width = longest.chars().count() as i32 * 6 + 42;
    let [left, top, right, bottom] = node("mins").rect;
    assert_eq!([left, right - left], [88, width]);
    // Stacked 12 px lines 2 px apart, then the 9 px bottom pad.
    assert_eq!(bottom - top, 4 * 12 + 3 * 2 + 9);
    for (index, (text, _, rect)) in shown.iter().enumerate() {
        let line_top = top + index as i32 * 14;
        assert_eq!(*rect, [left, line_top, right - 8, line_top + 12], "{text}");
    }
}

#[test]
fn t_iwn_06_context_limits_gold_and_four_corners() {
    let mut fixture = Fixture::new(
        r#"
[tooltip]
lines=[
    {text='{ctx}'},
    {text='A|B',split=true},
    {text='Dura {durability}'},
    {text='Price {buy_price}'},
    {text='items.detail',tail=true},
]
"#,
    );
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let listing = entry(BAG, 1);
    let item = data.item(&listing.inst);
    let window = WindowFields {
        buy_price: Some(64),
        ..WindowFields::default()
    };
    let limit = TooltipBodyLimit { priced: 2, plain: 4 };
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile: fixture.profile.profile(),
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: Some(&limit),
        money_items: &[ITEM + 1],
        extras_at: None,
    };
    for kind in [
        Kind::Inventory,
        Kind::ShopBuy,
        Kind::ShopSell,
        Kind::Storage,
        Kind::Trade,
        Kind::Loot,
        Kind::Service,
        Kind::Hotkey,
        Kind::View,
        Kind::Stall,
        Kind::StallBoard,
        Kind::Mall,
        Kind::Showcase,
    ] {
        let ctx = ItemContext {
            item,
            kind,
            window: &window,
            player: &player,
            now: 0,
        };
        let lines = composer.item(&ctx, None, |_, _| vec![]);
        let mut expected = vec![kind.name(), "A", "B"];
        if !kind.priced() && kind != Kind::View {
            expected.push("Dura 25");
        }
        expected.push("Last");
        assert_eq!(
            lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
            expected
        );
    }
    let mut money = Item {
        number: ITEM + 1,
        count: Some(8),
        ..item
    };
    for (count, expected) in [(Some(8), "8 Test armour"), (Some(0), "Test armour")] {
        money.count = count;
        let ctx = ItemContext {
            item: money,
            kind: Kind::Loot,
            window: &window,
            player: &player,
            now: 0,
        };
        let lines = composer.item(&ctx, None, |_, _| vec![]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, expected);
    }
    for ([x, y], expected) in [
        ([0., 0.], [28, 2]),
        ([799., 0.], [681, 2]),
        ([0., 599.], [28, 541]),
        ([799., 599.], [681, 541]),
    ] {
        let position = super::layout::item_position(CursorPosition { x, y }, [120, 60], [800, 600], 26);
        assert_eq!(position, expected);
    }
    assert_eq!(
        super::layout::item_position(CursorPosition { x: 10., y: 260. }, [120, 300], [800, 500], 26),
        [38, 200]
    );
}

/// A `loot` window with four loot cells, `loot_0` to `loot_3`, 20 px wide every 25 px along the top.
fn loot_window(fixture: &Fixture) -> (Windows, WindowManager) {
    let registry = registry_for(&["loot"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    let mut layout = "format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,100,40]\n".to_owned();
    for index in 0..4 {
        let left = index * 25;
        let right = left + 20;
        layout += &format!(
            "[[root.children]]\nid='loot_{index}'\nkind='area'\narea_kind='loot_cells'\nrect=[{left},0,{right},20]\n"
        );
    }
    ui.insert_layout("ui/loot".into(), layout::read(layout.as_bytes()).unwrap());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    (windows, ui)
}

// IWN-095, IWN-050: with `iwn.loot.money_icon_item` and money at the opening, the money takes loot cell 0 and entry i
// shows in cell i + 1, so a cell's tooltip is the item it shows: the money cell's is the money icon item with the
// bundle's money as its count (one IWN-055 line when that item is a money item), and it shows none once the money is
// taken. Without the setting, cell i shows entry i.
#[test]
fn t_iwn_12_loot_cell_tooltips_follow_the_money_cell_shift() {
    use crate::{
        items::core::{Core, Player},
        session::messages::LootEntry,
    };
    // The money icon is the fixture's named item; the entries are other items.
    const MONEY_ICON: u32 = ITEM;
    let contents = |money| ServerMessage::LootContents {
        bundle: 4,
        money,
        entries: (0..3)
            .map(|index| LootEntry {
                index,
                item: ITEM + 1 + u32::from(index),
                count: u32::from(index) + 2,
            })
            .collect(),
    };
    for icon in [Some(MONEY_ICON), None] {
        let icon_setting = icon.map_or(String::new(), |icon| {
            format!("[iwn.loot]\nmoney_icon_item = {icon}\n")
        });
        let fixture = Fixture::new(&format!(
            "[iwn]\narea_kinds = [{{kind='loot_cells', role='loot'}}]\n{icon_setting}[tooltip]\nlines = [{{text='{{name}}'}}]\n"
        ));
        let (windows, mut ui) = loot_window(&fixture);
        let id = windows.id("loot").unwrap();
        let player = Player::default();
        let options = Options::from_profile(fixture.profile.profile());
        let data = item_data(&fixture, &player, &options);
        let mut core = Core::default();
        let mut loot = Loot::default();
        let mut sources = source::Sources::default();
        let mut carried = Carried::default();
        loot.select(&mut core, &mut ui, &windows, 4);
        let inventory = Inventory::default();
        let status = Status::default();
        let values = status.values(
            &fixture.character,
            &fixture.tables,
            fixture.profile.profile(),
            0,
            0,
            0,
        );
        for money in [500, 0] {
            let message = contents(money);
            core.observe(&mut ui, &data, &message, None);
            loot.observe(&mut core, &mut ui, &windows, &data, &message, (None, None));
            // The opening places the window at the cursor (IWN-095); put it back at the origin.
            ui.move_to(id, [0, 0]);
            sources.observe(&mut carried, &message);
            let view = source::View {
                sources: &sources,
                carried: &carried,
                data: source::Data {
                    profile: Some(&fixture.profile),
                    tables: &fixture.tables,
                },
                inventory: &inventory,
                loot: &loot,
                prices: None,
            };
            let hovered = (0..4)
                .map(|cell| {
                    let point = CursorPosition {
                        x: f64::from(cell * 25 + 10),
                        y: 10.,
                    };
                    view.hover_on_page(
                        &windows,
                        &ui,
                        (id, &[], &[]),
                        point,
                        &[MONEY_ICON],
                        source::Pages::default(),
                    )
                    .map(|hovered| (hovered.kind, hovered.item.number, hovered.item.count))
                })
                .collect::<Vec<_>>();
            let entry = |index: u32| Some((Kind::Loot, ITEM + 1 + index, Some(u64::from(index) + 2)));
            let expected = match (icon, money) {
                (Some(_), 500) => vec![
                    Some((Kind::Loot, MONEY_ICON, Some(500))),
                    entry(0),
                    entry(1),
                    entry(2),
                ],
                // IWN-095: the money cell empties, and stays empty, once money is 0.
                (Some(_), _) => vec![None, entry(0), entry(1), entry(2)],
                (None, _) => vec![entry(0), entry(1), entry(2), None],
            };
            assert_eq!(hovered, expected, "money icon {icon:?}, bundle money {money}");
            if icon.is_some() && money > 0 {
                // IWN-055: the money cell's tooltip is the money line of the icon item when it is a money item.
                let money_cell = view
                    .hover_on_page(
                        &windows,
                        &ui,
                        (id, &[], &[]),
                        CursorPosition { x: 10., y: 10. },
                        &[],
                        source::Pages::default(),
                    )
                    .unwrap();
                let mut composer = Composer {
                    strings: Strings {
                        text: Text {
                            profile: fixture.profile.profile(),
                            catalog: &fixture.catalog,
                            language: "en",
                        },
                        formats: &mut BTreeMap::new(),
                    },
                    settings: &fixture.settings,
                    rows: &fixture.rows,
                    body_limit: None,
                    money_items: &[MONEY_ICON],
                    extras_at: None,
                };
                let lines = composer.hovered(&money_cell, &view, &values, (0, None), |_, _, _| vec![]);
                assert_eq!(
                    lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
                    ["500 Test armour"]
                );
            }
        }
    }
}

// IWN-096 (Q-1912): with `iwn.loot.notice_item_colour`, an item's loot notice prints in the colour of the first title
// row that has a colour in the item's `loot` tooltip, else in `iwn.loot.notice_colour`; money lines and the setting
// off or absent keep the fixed colour.
#[test]
fn q1912_iwn_096_item_loot_notice_takes_the_tooltip_title_colour() {
    use crate::items::core::{Core, Player};
    const FIXED: u32 = 0xff33_5577;
    const TITLE: u32 = 0xff00_ff00;
    let coloured = "lines = [
    {text='Body', colours=[{when='default', colour=0xff111111}]},
    {text='{name}', style='title', when='ctx = inventory', colours=[{when='default', colour=0xff222222}]},
    {text='{name}', style='title'},
    {text='{name}', style='title', colours=[{when='ctx = loot', colour=0xff00ff00}, {when='default', colour=0xff0000ff}]},
]";
    let uncoloured = "lines = [
    {text='Body', colours=[{when='default', colour=0xff111111}]},
    {text='{name}', style='title'},
]";
    let mut catalog = Catalog::new("en").unwrap();
    let table = strings::parse_source(
        "en",
        "items",
        b"'items.test_name'='Test armour'\n'items.loot.notice'='{taker} took {item}'\n'items.loot.notice_money'='{taker} took {count}'\n",
    )
    .unwrap();
    catalog
        .insert(
            &strings::asset_path("en", "items").unwrap(),
            strings::write(&table).unwrap(),
        )
        .unwrap();
    for (case, setting, rows, item, expected) in [
        (
            "on, a coloured title row",
            "notice_item_colour = true\n",
            coloured,
            ITEM,
            TITLE,
        ),
        ("off", "notice_item_colour = false\n", coloured, ITEM, FIXED),
        ("absent", "", coloured, ITEM, FIXED),
        (
            "on, no coloured title row",
            "notice_item_colour = true\n",
            uncoloured,
            ITEM,
            FIXED,
        ),
        ("on, money", "notice_item_colour = true\n", coloured, 0, FIXED),
    ] {
        let fixture = Fixture::new(&format!(
            "[iwn.loot]\nnotice_colour = {FIXED}\n{setting}[tooltip]\n{rows}\n"
        ));
        let profile = fixture.profile.profile();
        let tooltip = Tooltip::new(profile);
        let status = Status::default();
        let values = status.values(&fixture.character, &fixture.tables, profile, 0, 0, 0);
        // The runtime asks only for an item's colour; a money line ignores one it is given.
        let title_colour = tooltip.loot_notice_colour(
            (&fixture.rows, &fixture.settings, profile),
            source::Data {
                profile: Some(&fixture.profile),
                tables: &fixture.tables,
            },
            &values,
            (ITEM, 3),
        );
        let player = Player::default();
        let options = Options::from_profile(profile);
        let data = crate::items::core::Data {
            catalog: &catalog,
            ..item_data(&fixture, &player, &options)
        };
        let mut ui = WindowManager::new(Default::default(), [800, 600], UiScale::default()).unwrap();
        let mut core = Core::default();
        // Money notices print only for the local receiver (IWN-096).
        let own_name = (item == 0).then_some("Player");
        Loot::default().observe(
            &mut core,
            &mut ui,
            &Windows::default(),
            &data,
            &ServerMessage::LootNotice {
                taker: "Ally".into(),
                receiver: "Player".into(),
                item,
                count: 3,
            },
            (own_name, title_colour),
        );
        assert_eq!(
            core.notices
                .iter()
                .map(|notice| (notice.text.as_str(), notice.colour))
                .collect::<Vec<_>>(),
            [(
                if item == 0 {
                    "Ally took 3"
                } else {
                    "Ally took Test armour"
                },
                expected
            )],
            "{case}"
        );
    }
}

// IWN-101: release microbenchmark for a full rebuild, including live layout updates.
// The measurements model warm font metrics, as in repeatedly rebuilding a hovered tooltip.
#[test]
#[ignore = "release microbenchmark, run with --release --ignored"]
fn iwn_101_40_line_tooltip_rebuild() {
    let rows = (0..40)
        .map(|n| format!("{{text='Line {n} {{name}} {{count:int}}'}}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut fixture = Fixture::new(&format!("[tooltip]\nlines=[{rows}]"));
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile: fixture.profile.profile(),
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let item = entry(BAG, 1);
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let ctx = ItemContext {
        item: data.item(&item.inst),
        kind: Kind::Inventory,
        window: &WindowFields::default(),
        player: &player,
        now: 0,
    };

    let registry = registry::read(b"[item_info]\nlayout='ui/item_info'").unwrap();
    let mut ui = WindowManager::new(registry.clone(), [1024, 768], UiScale::default()).unwrap();
    let mut layout = "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n[[root.children]]\nid='mins'\nkind='static'\nrect=[0,0,100,100]\n".to_owned();
    for index in 0..40 {
        use std::fmt::Write;
        writeln!(layout, "[[root.children]]\nid='string_{index}'\nrect=[0,0,50,10]\nkind='text'\nfont={{role='ui',size=11}}").unwrap();
    }
    ui.insert_layout(
        "ui/item_info".into(),
        self::layout::read(layout.as_bytes()).unwrap(),
    );
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |_| None),
        1,
        &registry,
    );
    let mut layout = super::layout::Layout::default();
    let roles = cs_formats::font::roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'").unwrap();
    let font = std::sync::Arc::<[u8]>::from(
        &include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf")[..],
    );
    let mut metrics = TextEngine::new(roles, |_| Some(font.clone())).unwrap();
    let mut rebuild = || {
        let lines = composer.item(black_box(&ctx), None, |_, _| vec![]);
        assert_eq!(lines.len(), 40);
        layout.paint(
            &windows,
            &mut ui,
            &mut metrics,
            Presentation {
                settings: &fixture.settings,
                rows: &fixture.rows,
                text: composer.strings.text,
            },
            CursorPosition { x: 60., y: 60. },
            lines,
        );
        black_box(&ui);
    };
    rebuild();
    let iterations = 2000;
    let start = Instant::now();
    for _ in 0..iterations {
        rebuild();
    }
    let elapsed = start.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);
    eprintln!("40-line tooltip rebuild: {elapsed:.3} ms");
    assert!(elapsed <= 0.2, "IWN-101: {elapsed:.3} ms exceeds 0.2 ms");
}

#[test]
fn character_seal_tooltip_rows_use_the_bound_character_and_replace_level_rows() {
    let mut fixture = Fixture::with_seal_rows(
        r#"[tooltip]
lines=[{text='{name}'},{text='Ordinary level {level}'}]"#,
        Some(
            r#"
[ixc.seal]
progress_format='{:.2}'
[ixc.seal.tooltip]
replace=true
rows=[{when='sealed_level >= 12',text='{sealed_name} {sealed_level} {sealed_progress} {sealed_race} {sealed_class}'}]
"#,
        ),
    );
    for (name, id, label) in [
        ("races", 8u32, "items.test_race"),
        ("classes", 6, "items.test_class"),
    ] {
        let schema = cs_formats::table::Schema::from_toml(
            "column=[{name='id',type='u32',key=true},{name='name',type='text'}]",
        )
        .unwrap();
        let mut builder = TableBuilder::new(&schema);
        assert!(builder.push_row(RowInput::<()>::new(()).with("id", id).with("name", label)));
        fixture.tables.insert(
            name.into(),
            cs_formats::table::Table::from_bytes(builder.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
    }
    let profile = fixture.profile.profile();
    let status = Status::default();
    let values = status.values(&fixture.character, &fixture.tables, profile, 0, 0, 0);
    let text = Text {
        profile,
        catalog: &fixture.catalog,
        language: "en",
    };
    let mut composer = Composer {
        strings: Strings {
            text,
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let entry = entry(BAG, 2);
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let record = SealRecord {
        serial: 2,
        name: "Bound Sample".into(),
        level: 12,
        progress: 725,
        race: 8,
        class: 6,
        nation: 1,
    };
    let fields = WindowFields {
        sealed_name: Some(&record.name),
        sealed_level: Some(record.level),
        ..Default::default()
    };
    let ctx = ItemContext {
        item: data.item(&entry.inst),
        kind: Kind::Inventory,
        window: &fields,
        player: &values,
        now: 0,
    };
    let ordinary = composer.item(&ctx, None, |_, _| vec![]);
    assert!(
        ordinary
            .iter()
            .any(|line| line.text.starts_with("Ordinary level"))
    );
    let bound = composer.item(&ctx, Some(&record), |_, _| vec![]);
    assert_eq!(
        bound.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        ["Test armour", "Bound Sample 12 7.25 Sample Race Sample Class",]
    );
}

#[test]
fn ixc_049_seal_rows_follow_the_own_rows_without_replace_and_need_a_record() {
    let mut fixture = Fixture::with_seal_rows(
        r#"[tooltip]
lines=[{text='{name}'},{text='Ordinary level {level}'}]"#,
        Some(
            r#"
[ixc.seal.tooltip]
rows=[{text='{sealed_name} {sealed_level}'},{text='At {sealed_progress}'}]
"#,
        ),
    );
    let profile = fixture.profile.profile();
    let status = Status::default();
    let values = status.values(&fixture.character, &fixture.tables, profile, 0, 0, 0);
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile,
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let entry = entry(BAG, 2);
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let record = SealRecord {
        serial: 2,
        name: "Bound Sample".into(),
        level: 12,
        progress: 7_260,
        race: 8,
        class: 6,
        nation: 1,
    };
    let fields = WindowFields::default();
    let ctx = ItemContext {
        item: data.item(&entry.inst),
        kind: Kind::Inventory,
        window: &fields,
        player: &values,
        now: 0,
    };
    let texts = |lines: Vec<Line>| lines.into_iter().map(|line| line.text).collect::<Vec<_>>();
    // Without a record, nothing extra.
    let ordinary = texts(composer.item(&ctx, None, |_, _| vec![]));
    assert_eq!(ordinary.len(), 2);
    assert!(ordinary[1].starts_with("Ordinary level"));
    // With a record and `replace` false, the item's own rows stay and the seal rows follow them; progress is
    // scaled by 1/100 and formatted with the default `{:.0}`.
    let bound = texts(composer.item(&ctx, Some(&record), |_, _| vec![]));
    let mut expected = ordinary.clone();
    expected.extend(["Bound Sample 12".to_owned(), "At 73".to_owned()]);
    assert_eq!(bound, expected);
}

// IXC-049, IWN-051, STR-010 (Q-2019): the seal rows go at the tooltip's `extras` row, which adds no line, and the
// composer records where that row sits; `{value:2.0}` pads the progress to two characters as C's `%2.f`.
// Without a record the marker still adds nothing.
#[test]
fn ixc_049_q2019_seal_rows_go_at_the_extras_row_and_progress_takes_a_width() {
    let mut fixture = Fixture::with_seal_rows(
        r#"[tooltip]
lines=[{text='{name}'},{extras=true},{text='Ordinary level {level}'}]"#,
        Some(
            r#"
[ixc.seal]
progress_format='{value:2.0}'
[ixc.seal.tooltip]
rows=[{text='{sealed_name} {sealed_level}'},{text='EXP : {sealed_progress}'}]
"#,
        ),
    );
    let profile = fixture.profile.profile();
    let status = Status::default();
    let values = status.values(&fixture.character, &fixture.tables, profile, 0, 0, 0);
    let mut composer = Composer {
        strings: Strings {
            text: Text {
                profile,
                catalog: &fixture.catalog,
                language: "en",
            },
            formats: &mut fixture.formats,
        },
        settings: &fixture.settings,
        rows: &fixture.rows,
        body_limit: None,
        money_items: &[],
        extras_at: None,
    };
    let entry = entry(BAG, 2);
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let record = |progress| SealRecord {
        serial: 2,
        name: "Bound Sample".into(),
        level: 12,
        progress,
        race: 8,
        class: 6,
        nation: 1,
    };
    let fields = WindowFields::default();
    let ctx = ItemContext {
        item: data.item(&entry.inst),
        kind: Kind::Inventory,
        window: &fields,
        player: &values,
        now: 0,
    };
    let texts = |lines: Vec<Line>| lines.into_iter().map(|line| line.text).collect::<Vec<_>>();
    let ordinary = texts(composer.item(&ctx, None, |_, _| vec![]));
    assert_eq!(ordinary.len(), 2, "{ordinary:?}");
    assert!(ordinary[1].starts_with("Ordinary level"));
    assert_eq!(composer.extras_at, Some(1));
    for (progress, shown) in [(0, "EXP :  0"), (700, "EXP :  7"), (1_234, "EXP : 12")] {
        let bound = texts(composer.item(&ctx, Some(&record(progress)), |_, _| vec![]));
        assert_eq!(
            bound,
            [
                ordinary[0].as_str(),
                "Bound Sample 12",
                shown,
                ordinary[1].as_str()
            ]
        );
        assert_eq!(composer.extras_at, Some(3));
    }
}

// FAM-011 (T-FAM-02): a familiar item whose serial has a record gets `fam.tooltip.rows` (default name, level and
// progress and satiety ÷ 100 by `fam.percent_format`); records follow a full list, a partial update and a removal;
// without a record, or for an item that is not a familiar, nothing is added.
#[test]
fn t_fam_02_fam_011_familiar_items_with_a_record_get_the_tooltip_rows() {
    use crate::session::m13::FamiliarRecord;
    const FAMILIAR: u32 = 92;
    let mut fixture = Fixture::new("");
    let definitions = engine_tables().unwrap();
    let mut items = TableBuilder::new(definitions.get("items").unwrap());
    for (id, familiar) in [(ITEM, "none"), (FAMILIAR, "familiar")] {
        items.push_row(
            RowInput::new(())
                .with("id", id)
                .with("name", "items.test_name")
                .with("category", "other")
                .with("stack_max", 1u32)
                .with("familiar", familiar),
        );
    }
    let items = items.finish(&NoResolver).unwrap();
    let table = fixture
        .profile
        .profile()
        .tables()
        .open("items", items.bytes())
        .unwrap();
    fixture.tables.insert("items".into(), table);
    let status = Status::default();
    let player = status.values(
        &fixture.character,
        &fixture.tables,
        fixture.profile.profile(),
        0,
        0,
        0,
    );
    let data = source::Data {
        profile: Some(&fixture.profile),
        tables: &fixture.tables,
    };
    let instance = |serial, item| ItemInst {
        serial,
        item,
        count: 1,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    };
    let record = |serial, name: &str, level, progress, satiety| FamiliarRecord {
        serial,
        kind: 1,
        name: name.into(),
        level,
        progress,
        satiety,
    };
    let fields = WindowFields::default();
    let mut rows = |records: &BTreeMap<u64, FamiliarRecord>, inst: &ItemInst| -> Vec<String> {
        let item = Item {
            number: inst.item,
            view: data.view(inst.item),
            instance: Some(inst),
            count: None,
        };
        let Some(record) = familiar_record(item, records) else {
            return Vec::new();
        };
        let mut composer = Composer {
            strings: Strings {
                text: Text {
                    profile: fixture.profile.profile(),
                    catalog: &fixture.catalog,
                    language: "en",
                },
                formats: &mut fixture.formats,
            },
            settings: &fixture.settings,
            rows: &fixture.rows,
            body_limit: None,
            money_items: &[],
            extras_at: None,
        };
        let ctx = ItemContext {
            item,
            kind: Kind::Inventory,
            window: &fields,
            player: &player,
            now: 0,
        };
        let mut lines = Vec::new();
        composer.familiar_rows(&ctx, record, &mut lines);
        lines.into_iter().map(|line| line.text).collect()
    };
    let (first, second, plain) = (instance(30, FAMILIAR), instance(31, FAMILIAR), instance(32, ITEM));
    let mut records = BTreeMap::new();
    crate::m13::familiars::record_updates(
        &mut records,
        true,
        &[
            record(30, "Pip", 2, 750, 8000),
            record(31, "Mo", 9, 12345, 1),
            record(32, "Not", 1, 0, 0),
        ],
        &[],
    );
    assert_eq!(
        rows(&records, &first),
        ["Name: Pip", "Level: 2", "Progress: 7.50", "Satiety: 80.00"]
    );
    assert_eq!(
        rows(&records, &second),
        ["Name: Mo", "Level: 9", "Progress: 123.45", "Satiety: 0.01"]
    );
    assert!(rows(&records, &plain).is_empty(), "not a familiar item");
    // A partial update replaces the record of its serial; a removal drops one.
    crate::m13::familiars::record_updates(&mut records, false, &[record(30, "Pip", 3, 0, 10000)], &[31]);
    assert_eq!(
        rows(&records, &first),
        ["Name: Pip", "Level: 3", "Progress: 0.00", "Satiety: 100.00"]
    );
    assert!(rows(&records, &second).is_empty(), "no record, no rows");
    let mut placed = |records: &BTreeMap<u64, FamiliarRecord>, inst: &ItemInst| -> Vec<String> {
        let item = Item {
            number: inst.item,
            view: data.view(inst.item),
            instance: Some(inst),
            count: None,
        };
        let Some(record) = familiar_record(item, records) else {
            return Vec::new();
        };
        let mut composer = Composer {
            strings: Strings {
                text: Text {
                    profile: fixture.profile.profile(),
                    catalog: &fixture.catalog,
                    language: "en",
                },
                formats: &mut fixture.formats,
            },
            settings: &fixture.settings,
            rows: &fixture.rows,
            body_limit: None,
            money_items: &[],
            extras_at: Some(1),
        };
        let ctx = ItemContext {
            item,
            kind: Kind::Inventory,
            window: &fields,
            player: &player,
            now: 0,
        };
        let mut lines = vec![
            Line {
                text: "Title".into(),
                colour: WHITE,
                style: "title".into(),
                align: Align::Centre,
            },
            Line {
                text: "Weight".into(),
                colour: WHITE,
                style: "body".into(),
                align: Align::Left,
            },
        ];
        composer.familiar_rows(&ctx, record, &mut lines);
        lines.into_iter().map(|line| line.text).collect()
    };
    // IWN-051 (Q-2019): at the tooltip's `extras` row (here after its first line) the rows go there, not last.
    assert_eq!(
        placed(&records, &first),
        [
            "Title",
            "Name: Pip",
            "Level: 3",
            "Progress: 0.00",
            "Satiety: 100.00",
            "Weight"
        ]
    );
}

// T-ITM-04, ITM-028: the shown name is a replacing variant's name, else the base name, with `selfname` filled in; a
// combined upgrade above 0 is formatted with `items.name_upgrade`, by default `{name} +{upgrade}`.
#[test]
fn t_itm_04_itm_028_shown_name_takes_replacing_variant_names_upgrades_and_selfname() {
    use cs_world::items::{ItemAudience, ItemCatalog};

    let definitions = engine_tables().unwrap();
    let mut items = TableBuilder::new(definitions.get("items").unwrap());
    items.push_row(
        RowInput::new(())
            .with("id", 1000u32)
            .with("name", "items.base_name")
            .with("category", "weapon")
            .with("variant_set", 1u16),
    );
    let mut variants = TableBuilder::new(definitions.get("item_variants").unwrap());
    for row in [
        RowInput::new(()).with("id", 1000u32),
        RowInput::new(())
            .with("id", 1001u32)
            .with("name", "items.variant_name")
            .with("name_mode", "replace"),
        RowInput::new(())
            .with("id", 1002u32)
            .with("name", "items.variant_name"),
        RowInput::new(()).with("id", 1003u32).with("upgrade", 7u8),
        RowInput::new(())
            .with("id", 1004u32)
            .with("name", "items.variant_name")
            .with("name_mode", "replace")
            .with("upgrade", 3u8),
    ] {
        assert!(variants.push_row(row));
    }
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='name-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['items']",
        )
        .with("profile/items.toml", "variant_divisor = 1000")
        .with("tables/items.cstbl", items.finish(&NoResolver).unwrap().bytes())
        .with(
            "tables/item_variants.cstbl",
            variants.finish(&NoResolver).unwrap().bytes(),
        );
    let profile = ItemProfile::load(&source, &profile_schema().unwrap(), &definitions).unwrap();
    let catalog = ItemCatalog::open(profile, &source, ItemAudience::Server).unwrap();

    let names = |upgrade: Option<&str>| {
        let mut strings_catalog = Catalog::new("en").unwrap();
        let mut content =
            "'items.base_name'='Blade of {selfname}'\n'items.variant_name'='Rune blade'\n".to_owned();
        if let Some(format) = upgrade {
            content += &format!("'items.name_upgrade'={format:?}\n");
        }
        let table = strings::parse_source("en", "items", content.as_bytes()).unwrap();
        strings_catalog
            .insert(
                &strings::asset_path("en", "items").unwrap(),
                strings::write(&table).unwrap(),
            )
            .unwrap();
        let mut formats = BTreeMap::new();
        let mut strings = Strings {
            text: Text {
                profile: catalog.profile().profile(),
                catalog: &strings_catalog,
                language: "en",
            },
            formats: &mut formats,
        };
        (1000..=1004)
            .map(|number| shown_name(&mut strings, catalog.resolve(number), "Hero"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(None),
        [
            "Blade of Hero",
            "Rune blade",
            "Blade of Hero",
            "Blade of Hero +7",
            "Rune blade +3"
        ]
    );
    assert_eq!(
        names(Some("{name} [{upgrade}]"))[3..],
        ["Blade of Hero [7]", "Rune blade [3]"]
    );
}

/// Fixed-pitch text measurement for tooltip painting: 6 px per character, 12 px lines.
struct Mono;

impl TextMetrics for Mono {
    fn measure(&mut self, _: &layout::Font, _: f32, text: &str) -> cs_ui::text::TextMeasurement {
        cs_ui::text::TextMeasurement {
            width: text.chars().count() as f32 * 6.0,
            line_height: 12.0,
            ..Default::default()
        }
    }
}

/// Adds a synthetic `inventory_areas` table of `(id, key, kind, size)` rows.
fn add_inventory_areas(fixture: &mut Fixture, rows: &[(u32, &str, &str, u16)]) {
    let definitions = engine_tables().unwrap();
    let mut areas = TableBuilder::new(definitions.get("inventory_areas").unwrap());
    for &(id, key, kind, size) in rows {
        assert!(
            areas.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("key", key)
                    .with("kind", kind)
                    .with("size", size)
            )
        );
    }
    let areas = areas.finish(&NoResolver).unwrap();
    let areas = fixture
        .profile
        .profile()
        .tables()
        .open("inventory_areas", areas.bytes())
        .unwrap();
    fixture.tables.insert("inventory_areas".into(), areas);
}

/// The registry entries for `names`, each with the layout `ui/<name>`.
fn registry_for(names: &[&str]) -> registry::WindowRegistry {
    registry::read(
        names
            .iter()
            .map(|name| format!("[{name}]\nlayout='ui/{name}'\n"))
            .collect::<String>()
            .as_bytes(),
    )
    .unwrap()
}

/// An `item_info` layout with its background and 40 line texts.
fn item_info_layout() -> layout::Layout {
    let mut info = "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n[[root.children]]\nid='mins'\nkind='image'\nrect=[0,0,100,100]\n".to_owned();
    for index in 0..40 {
        info += &format!(
            "[[root.children]]\nid='string_{index}'\nrect=[0,0,50,10]\nkind='text'\nfont={{role='ui',size=11}}\n"
        );
    }
    layout::read(info.as_bytes()).unwrap()
}

/// Presents the tooltip for the cursor at `(x, y)`; the first `item_info` line while it is shown.
fn present_first_line(
    tooltip: &mut Tooltip,
    (windows, ui): (&Windows, &mut WindowManager),
    fixture: &Fixture,
    inventory: &Inventory,
    (x, y): (f64, f64),
) -> Option<String> {
    present_lines(tooltip, (windows, ui), fixture, inventory, (x, y), None)
        .into_iter()
        .next()
        .map(|(text, _)| text)
}

/// Presents the tooltip for the cursor at `(x, y)` with the client rule host `rules`; the shown
/// `item_info` lines with their colours, in order, or none while it is hidden.
fn present_lines(
    tooltip: &mut Tooltip,
    (windows, ui): (&Windows, &mut WindowManager),
    fixture: &Fixture,
    inventory: &Inventory,
    (x, y): (f64, f64),
    rules: Option<&Mutex<ScriptHost>>,
) -> Vec<(String, u32)> {
    present_drawn(
        tooltip,
        (windows, ui),
        fixture,
        inventory,
        (x, y),
        rules,
        Drawn::default(),
    )
}

/// What the item windows draw this frame, as the tooltip reads it.
#[derive(Default)]
struct Drawn<'a> {
    /// The window under the cursor and the units its cells draw, none where they show no item (IWN-001, Q-1909).
    cells: Option<(WindowId, Vec<DrawnCell>)>,
    /// The pages the paged windows show (IWN-062, IWN-070).
    pages: source::Pages,
    /// The shared price rules' inputs (ISV-140).
    prices: Option<Prices<'a>>,
}

/// [present_lines] with what the item windows draw: the cells of the window under the cursor (IWN-001, Q-1909) and
/// the pages shown.
fn present_drawn(
    tooltip: &mut Tooltip,
    (windows, ui): (&Windows, &mut WindowManager),
    fixture: &Fixture,
    inventory: &Inventory,
    (x, y): (f64, f64),
    rules: Option<&Mutex<ScriptHost>>,
    Drawn { cells, pages, prices }: Drawn<'_>,
) -> Vec<(String, u32)> {
    let profile = fixture.profile.profile();
    let status = Status::default();
    let player = status.values(&fixture.character, &fixture.tables, profile, 0, 0, 0);
    let info = windows.id("item_info").unwrap();
    ui.hide_immediately(info);
    tooltip.present(
        windows,
        ui,
        &mut Mono,
        Presentation {
            rows: &fixture.rows,
            settings: &fixture.settings,
            text: Text {
                profile,
                catalog: &fixture.catalog,
                language: "en",
            },
        },
        HoverFrame {
            data: source::Data {
                profile: Some(&fixture.profile),
                tables: &fixture.tables,
            },
            player: &player,
            familiar_records: &BTreeMap::new(),
            cursor: Some(CursorPosition { x, y }),
            view_items: [None, None],
            merchant: None,
            pages,
            seals: &HashMap::new(),
            inventory,
            loot: &Loot::default(),
            rules,
            prices,
            drawn_cells: cells.map(|(window, cells)| DrawnWindow {
                window,
                cells,
                service: Vec::new(),
            }),
        },
    );
    let Some(window) = ui.window(info).filter(|window| window.visible()) else {
        return Vec::new();
    };
    (0..LINE_COUNT)
        .filter_map(|index| {
            let node = windows.control(ui, "item_info", &format!("string_{index}"))?;
            let node = window.tree.node(node).filter(|node| !node.hidden)?;
            let layout::NodeKind::Text(text) = &node.kind else {
                return None;
            };
            Some((node.text.clone()?, text.colour))
        })
        .collect()
}

// T-IWN-06 (Q-1579, IWN-002): `iwn.area_kinds` rows may name an inventory area by its
// decimal ID or its key. Hovering a worn item, a bag item, and the shop and storage bag
// copies shows `item_info` either way, with or without an `inventory_areas` table. A
// service copy cell without an area uses the bag area whatever its key.
#[test]
fn t_iwn_06_area_ids_and_keys_show_item_info_in_inventory_and_bag_copies() {
    for (table, worn, bag) in [
        (true, "0", "1"),
        (true, "'equip'", "'pack'"),
        (false, "0", "1"),
        (false, "'worn'", "'bag'"),
    ] {
        let case = format!("table {table}, areas {worn} and {bag}");
        let mut fixture = Fixture::new(&format!(
            r#"
[iwn]
area_kinds = [
    {{kind='worn_cells', role='inv', area={worn}, window='inventory'}},
    {{kind='bag_cells', role='inv', area={bag}, window='inventory'}},
    {{kind='bag_copy', role='inv', area={bag}, window='shop'}},
    {{kind='bag_copy', role='inv', area={bag}, window='storage'}},
    {{kind='service_copy', role='copy', window='item_service'}},
]
[tooltip]
lines = [{{text='{{ctx}} {{name}}'}}]
"#
        ));
        if table {
            add_inventory_areas(&mut fixture, &[(0, "equip", "worn", 14), (1, "pack", "bag", 28)]);
        }
        let mut tooltip = Tooltip::new(fixture.profile.profile());
        tooltip.observe(&ServerMessage::Inventory {
            money: 0,
            weight: 0,
            capacity: 0,
            areas: vec![],
            slots: vec![entry(BAG, 19), entry(WORN, 18)],
        });
        let registry = registry_for(&["inventory", "shop", "storage", "item_service", "item_info"]);
        let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
        let cells = |first: (&str, &str), second: Option<(&str, &str)>| {
            let mut text =
                "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n".to_owned();
            for ((id, kind), rect) in [Some(first), second]
                .into_iter()
                .flatten()
                .zip(["[0,0,40,40]", "[50,0,90,40]"])
            {
                text +=
                    &format!("[[root.children]]\nid='{id}'\nkind='area'\narea_kind='{kind}'\nrect={rect}\n");
            }
            layout::read(text.as_bytes()).unwrap()
        };
        ui.insert_layout(
            "ui/inventory".into(),
            cells(("cell_2", "worn_cells"), Some(("cell_0", "bag_cells"))),
        );
        for name in ["shop", "storage"] {
            ui.insert_layout(format!("ui/{name}"), cells(("cell_0", "bag_copy"), None));
        }
        ui.insert_layout("ui/item_service".into(), cells(("cell_0", "service_copy"), None));
        ui.insert_layout("ui/item_info".into(), item_info_layout());
        let mut windows = Windows::default();
        windows.register(
            &mut ui,
            Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
            1,
            &registry,
        );
        let inventory = Inventory::default();
        for (window, x, kind) in [
            ("inventory", 20., "inventory"),
            ("inventory", 70., "inventory"),
            ("shop", 20., "shop_sell"),
            ("storage", 20., "storage"),
            ("item_service", 20., "service"),
        ] {
            for name in ["inventory", "shop", "storage", "item_service"] {
                let id = windows.id(name).unwrap();
                if name == window {
                    ui.show(id, true);
                } else {
                    ui.hide_immediately(id);
                }
            }
            let line = present_first_line(&mut tooltip, (&windows, &mut ui), &fixture, &inventory, (x, 20.));
            assert_eq!(
                line.as_deref(),
                Some(format!("{kind} Test armour").as_str()),
                "{case}: item_info over {window} at x = {x}"
            );
        }
    }
}

// IWN-050 (Q-1909, Q-2191): while an icon is held, its emptied source cell shows no tooltip and another filled cell
// still shows its own. After the drag ends there is no wait for the cursor to move (Q-2191, replacing Q-1804): the
// drop's request locks the window, which shows none; once the answer unlocks it, the tooltip shows at once with the
// cursor still, for what the cell under the cursor holds then.
#[test]
fn iwn_050_after_a_drop_the_tooltip_shows_once_the_window_is_idle() {
    use crate::{
        items::core::{Core, Hand, Source},
        session::messages::{AreaSize, InventoryReason, SlotChange},
    };
    let fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_cells', role='inv', area=1, window='inventory'}]
[tooltip]
lines = [{text='{name} {count:int}'}]
"#,
    );
    let mut other = entry(
        Pos {
            area: BAG.area,
            index: 1,
        },
        20,
    );
    other.inst.count = 4;
    // The answer to dropping the bag item on the other cell: the two swap places.
    let swapped = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Move,
        changes: vec![
            SlotChange {
                pos: BAG,
                inst: Some(other.inst.clone()),
            },
            SlotChange {
                pos: other.pos,
                inst: Some(entry(BAG, 19).inst),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    };
    let message = ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![AreaSize {
            area: BAG.area,
            size: 4,
        }],
        slots: vec![entry(BAG, 19), other],
    };
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&message);
    let registry = registry_for(&["inventory", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inventory".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_cells'\nrect=[0,0,40,40]\n\
              [[root.children]]\nid='cell_1'\nkind='area'\narea_kind='bag_cells'\nrect=[50,0,90,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let window = windows.id("inventory").unwrap();
    ui.show(window, true);
    let player = crate::items::core::Player::default();
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    let mut core = Core::default();
    core.observe(&mut ui, &data, &message, None);
    let inventory = Inventory::default();
    let source = inventory
        .cells(&ui, &windows, &data, &core)
        .into_iter()
        .find(|cell| cell.source == Source::Place((BAG.area, BAG.index)))
        .expect("the bag cell");
    // One client frame: the server's answer if one arrives, the hand and the window's lock as the inventory left
    // them, then the tooltip over what the inventory draws.
    let mut frame = |held: bool, locked: bool, answer: Option<&ServerMessage>, (x, y): (f64, f64)| {
        if let Some(message) = answer {
            tooltip.observe(message);
            core.observe(&mut ui, &data, message, None);
        }
        core.hand = held.then(|| Hand {
            cell: source.clone(),
            item: entry(BAG, 19).inst,
            size: [40, 40],
        });
        ui.set_locked(window, locked);
        let drawn = core.drawn_counts(&inventory.cells(&ui, &windows, &data, &core));
        present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (x, y),
            None,
            Drawn {
                cells: Some((window, drawn)),
                ..Drawn::default()
            },
        )
        .into_iter()
        .next()
        .map(|(text, _)| text)
    };
    let shown = Some("Test armour 1");
    let other = Some("Test armour 4");
    // `locked`: whether the drop's request locks the inventory on that frame; `answer`: the server's answer, which
    // arrives before that frame.
    for (step, held, locked, answer, point, expected) in [
        ("hovering the bag item", false, false, None, (20., 20.), shown),
        (
            "its icon held, over its emptied source cell",
            true,
            false,
            None,
            (20., 20.),
            None,
        ),
        (
            "another filled cell during the hold",
            true,
            false,
            None,
            (70., 20.),
            other,
        ),
        ("back over the source cell", true, false, None, (20., 20.), None),
        // Dropped back on its own cell: nothing to ask, so the window stays idle.
        ("the drop frame", false, false, None, (20., 20.), shown),
        ("the cursor stays still", false, false, None, (20., 20.), shown),
        // Before Q-2191 none showed until the cursor moved (Q-1804).
        ("and still", false, false, None, (20., 20.), shown),
        // Dropped on the other cell: the move's request locks the window until the answer swaps the two.
        ("held over the other cell", true, false, None, (70., 20.), other),
        (
            "dropped there, the request sent",
            false,
            true,
            None,
            (70., 20.),
            None,
        ),
        ("the request is pending", false, true, None, (70., 20.), None),
        (
            "the answer swaps them and unlocks",
            false,
            false,
            Some(&swapped),
            (70., 20.),
            shown,
        ),
        ("the cursor stays still", false, false, None, (70., 20.), shown),
        ("over the first cell", false, false, None, (20., 20.), other),
        // A drop away from the cells shows the item again when the cursor returns over it.
        ("held away from the cells", true, false, None, (60., 60.), None),
        ("dropped there", false, false, None, (60., 60.), None),
        ("back over the item", false, false, None, (70., 20.), shown),
    ] {
        assert_eq!(frame(held, locked, answer, point).as_deref(), expected, "{step}");
    }
}

// IWN-050 (Q-2179, replacing Q-1908's wait for the cursor to move): after a right click on an icon that acts on
// the item, the tooltip shows at once for what the cell still holds, with the cursor still. The click's request
// locks the window, which shows none; once the reply unlocks it, a cell that still holds the item shows it at once,
// and a cell the reply emptied (a frame before the unlock) shows none.
#[test]
fn iwn_050_q2179_after_a_right_click_the_tooltip_shows_what_the_cell_still_holds() {
    use crate::session::messages::{InventoryReason, SlotChange};
    let fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_cells', role='inv', area=1, window='inventory'}]
[tooltip]
lines = [{text='{name}'}]
"#,
    );
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![entry(BAG, 19)],
    });
    let registry = registry_for(&["inventory", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inventory".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_cells'\nrect=[0,0,40,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let window = windows.id("inventory").unwrap();
    ui.show(window, true);
    let inventory = Inventory::default();
    let shown = Some("Test armour");
    let moved_out = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Move,
        changes: vec![SlotChange { pos: BAG, inst: None }],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    };
    // The tooltip takes no right-click input since Q-2179: each frame it reads the cell and the window's lock.
    // `locked`: whether the inventory is locked by the click's request on that frame; `reply`: a server message
    // that arrives before that frame.
    for (step, (x, y), locked, reply, expected) in [
        ("hovering the bag item", (20., 20.), false, None, shown),
        // Before Q-2179 no tooltip showed from the press until the cursor moved (Q-1908).
        ("the right press", (20., 20.), false, None, shown),
        ("the right release sends a request", (20., 20.), true, None, None),
        ("the request is pending", (20., 20.), true, None, None),
        (
            "the request ends with the item still in its cell",
            (20., 20.),
            false,
            None,
            shown,
        ),
        ("the cursor stays still", (20., 20.), false, None, shown),
        ("a second right press", (20., 20.), false, None, shown),
        ("its release sends a move", (20., 20.), true, None, None),
        ("the move is pending", (20., 20.), true, None, None),
        (
            "the reply empties the cell, still locked",
            (20., 20.),
            true,
            Some(&moved_out),
            None,
        ),
        ("the window unlocks", (20., 20.), false, None, None),
        ("the cursor stays still", (20., 20.), false, None, None),
        ("the cursor moves one pixel", (21., 20.), false, None, None),
    ] {
        if let Some(message) = reply {
            tooltip.observe(message);
        }
        ui.set_locked(window, locked);
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (x, y),
            None,
            Drawn::default(),
        );
        assert_eq!(
            lines.first().map(|(text, _)| text.as_str()),
            expected,
            "{step}: {lines:?}"
        );
    }
}

// T-IWN-06 (Q-1579, IWN-002, MAP-403): a cell in the inventory's extra panel shows the
// area its bag buttons selected, and its tooltip shows that area's item: two extra bags
// hold different items at the same place.
#[test]
fn t_iwn_06_extra_panel_tooltip_follows_the_selected_bag() {
    use crate::{
        items::{
            core::{Core, Data as ItemsData, Player},
            inventory::Input,
        },
        m13::Merchants,
    };
    use cs_profile::engine::items_ui::Options;
    use cs_ui::{UiEvent, UiFrame};

    let mut fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='cos_cells', role='inv', area=3, window='inventory'}]
[iwn.inventory]
bag_buttons = [{control='btn_bag1', area='3'}, {control='btn_bag2', area='cos_b'}]
[tooltip]
lines = [{text='{name} {count:int}'}]
"#,
    );
    add_inventory_areas(
        &mut fixture,
        &[
            (0, "worn", "worn", 14),
            (1, "bag", "bag", 28),
            (3, "cos_a", "extra", 4),
            (4, "cos_b", "extra", 4),
        ],
    );
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    let stack = |area, count, serial| {
        let mut slot = entry(Pos { area, index: 0 }, serial);
        slot.inst.count = count;
        slot
    };
    tooltip.observe(&ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![stack(3, 3, 30), stack(4, 4, 40)],
    });
    let registry = registry_for(&["inventory", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inventory".into(),
        layout::read(
            br#"
format=1
design_size=[1024,768]
[root]
kind='window'
rect=[0,0,200,100]
[[root.children]]
id='btn_open_cos'
kind='button'
rect=[150,0,170,20]
[[root.children]]
id='btn_close_cos'
kind='button'
rect=[150,30,170,50]
[[root.children]]
id='btn_bag1'
kind='button'
rect=[110,0,130,20]
[[root.children]]
id='btn_bag2'
kind='button'
rect=[110,30,130,50]
[[root.children]]
id='base_cos'
kind='window'
rect=[0,0,100,100]
[[root.children.children]]
id='cell_0'
kind='area'
area_kind='cos_cells'
rect=[0,0,40,40]
"#,
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    assert!(ui.show(windows.id("inventory").unwrap(), true));

    let options = Options::from_profile(fixture.profile.profile());
    let player = Player {
        hp: 1,
        ..Default::default()
    };
    let merchants = Merchants::new(fixture.profile.profile());
    let mut core = Core::default();
    let mut inventory = Inventory::default();
    let mut frame = |inventory: &mut Inventory, ui: &mut WindowManager, click: Option<&str>| {
        let data = ItemsData {
            profile: fixture.profile.profile(),
            item_profile: Some(&fixture.profile),
            tables: &fixture.tables,
            catalog: &fixture.catalog,
            language: "en",
            player: &player,
            rows: &fixture.rows,
            options: &options,
        };
        inventory.before_input(&mut core, ui, &windows, &data);
        let frame = UiFrame {
            events: click
                .map(|role| UiEvent::Click {
                    node: windows.control(ui, "inventory", role).unwrap(),
                })
                .into_iter()
                .collect(),
            ..UiFrame::default()
        };
        let input = Input {
            frame: &frame,
            target: None,
            merchants: &merchants,
        };
        inventory.input(&mut core, ui, &windows, &data, input);
        inventory.refresh(&core, ui, &windows, &data);
    };
    frame(&mut inventory, &mut ui, None);
    frame(&mut inventory, &mut ui, Some("btn_open_cos"));
    for (button, expected) in [
        ("btn_bag2", "Test armour 4"),
        ("btn_bag1", "Test armour 3"),
        ("btn_bag2", "Test armour 4"),
    ] {
        frame(&mut inventory, &mut ui, Some(button));
        let line = present_first_line(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
        );
        assert_eq!(line.as_deref(), Some(expected), "after {button}");
    }
    frame(&mut inventory, &mut ui, Some("btn_close_cos"));
    let line = present_first_line(
        &mut tooltip,
        (&windows, &mut ui),
        &fixture,
        &inventory,
        (20., 20.),
    );
    assert_eq!(line, None, "a closed extra panel shows no tooltip");
}

/// Adds a synthetic `stats` table naming stat 2 `dex`, and sets the viewer's `dex` to `value`.
fn set_dex(fixture: &mut Fixture, value: i32) {
    if !fixture.tables.contains_key("stats") {
        let definitions = engine_tables().unwrap();
        let mut stats = TableBuilder::new(definitions.get("stats").unwrap());
        assert!(stats.push_row(RowInput::new(()).with("id", 2u32).with("key", "dex")));
        let stats = stats.finish(&NoResolver).unwrap();
        let stats = fixture
            .profile
            .profile()
            .tables()
            .open("stats", stats.bytes())
            .unwrap();
        fixture.tables.insert("stats".into(), stats);
    }
    fixture.character.stats = vec![(2, value)];
}

fn client_host(script: &str) -> Mutex<ScriptHost> {
    use cs_script::{HostOptions, Side, profile::engine_signatures};
    Mutex::new(
        ScriptHost::load(
            &[("profile/rules/tooltip.luau", script)],
            engine_signatures().unwrap(),
            HostOptions::default().with_side(Side::Client),
        )
        .unwrap(),
    )
}

// T-IWN-06 (IWN-051, MAP-410): `rule = true` rows are filled by the profile's scripted
// `tooltip_extra`, called once per row with that row's `part`. Its lines (string id, arguments,
// colour, alignment) appear at their rows between the static lines; a requirement line is red
// below the requirement and white at it. A profile without the hook, or whose hook fails or
// returns a bad shape, shows only the static lines, and a failing hook is not called again
// while the hovered item and its context stay the same.
#[test]
fn t_iwn_06_scripted_tooltip_extra_fills_rule_rows_by_part() {
    const RED: u32 = 0xffff_3c3c;
    let mut fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_cells', role='inv', area=1, window='inventory'}]
[tooltip]
lines = [
    {text='{name}', style='title'},
    {text='Static one'},
    {rule=true, part='line6'},
    {text='Static two'},
    {rule=true, part='line12'},
    {rule=true},
    {text='items.detail'},
]
"#,
    );
    let hook = client_host(
        r#"
        return { tooltip_extra = function(item, ctx, part)
            if item.id ~= 91 or item.durability ~= 25 or ctx.kind ~= "inventory" or ctx.worn
                or ctx.pos.area ~= 1 or ctx.player.name ~= "Test viewer" then
                error("unexpected inputs")
            end
            if part == "line6" then
                return {{ text = "items.attack_power", args = { value = 11 },
                    colour = 0xFFFFFFFF, style = "body", align = "left" }}
            elseif part == "line12" then
                local need = 80
                local colour = 0xFFFFFFFF
                if (ctx.player.stats.dex or 0) < need then colour = 0xFFFF3C3C end
                return {{ text = "items.required_dex", args = { value = need },
                    colour = colour, style = "body", align = "left" }}
            end
            return {}
        end }
        "#,
    );
    let other_rule = client_host("return { attack_distance = function(attacker, target) return 7 end }");
    let failing = client_host(
        r#"
        return { tooltip_extra = function(item, ctx, part)
            if part == "line6" then
                return {{ text = "items.attack_power", colour = "red", style = "body", align = "left" }}
            end
            error("broken hook")
        end }
        "#,
    );

    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![entry(BAG, 19)],
    });
    let registry = registry_for(&["inventory", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inventory".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_cells'\nrect=[0,0,40,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    assert!(ui.show(windows.id("inventory").unwrap(), true));
    let inventory = Inventory::default();
    let line = |text: &str, colour| (text.to_owned(), colour);
    let static_lines = vec![
        line("Test armour", WHITE),
        line("Static one", WHITE),
        line("Static two", WHITE),
        line("Last", WHITE),
    ];

    for (dex, requirement) in [(60, RED), (80, WHITE), (79, RED)] {
        set_dex(&mut fixture, dex);
        let lines = present_lines(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            Some(&hook),
        );
        assert_eq!(
            lines,
            [
                line("Test armour", WHITE),
                line("Static one", WHITE),
                line("  Attack Power : 11", WHITE),
                line("Static two", WHITE),
                line("  Required Dexterity : 80 ", requirement),
                line("Last", WHITE),
            ],
            "dex {dex}"
        );
    }
    assert_eq!(hook.lock().unwrap().consecutive_failures("tooltip_extra"), 0);

    for (case, rules) in [("no host", None), ("no hook", Some(&other_rule))] {
        let lines = present_lines(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            rules,
        );
        assert_eq!(lines, static_lines, "{case}");
    }

    for frame in 0..3 {
        let lines = present_lines(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            Some(&failing),
        );
        assert_eq!(lines, static_lines, "failing hook, frame {frame}");
    }
    let failing = failing.lock().unwrap();
    // One failed call per rule row for this hover, not one per row and frame.
    assert_eq!(failing.consecutive_failures("tooltip_extra"), 3);
    assert!(!failing.is_disabled("tooltip_extra"));
}

/// A one-unit service whose role 0 takes any item (IWN-086, IWN-087).
const SEAL_SERVICE: &str = r#"
[[row]]
id = 1
key = "fixture_seal"
inputs = [{ role = 0, key = "target", slots = 1, required = 1, accept = "true" }]
outcomes = [{ id = 1, key = "done", animation = "none" }]
"#;

/// The cells of `drawn` that show no item.
fn empty_nodes(drawn: &[DrawnCell]) -> Vec<NodeId> {
    drawn
        .iter()
        .filter(|(_, count)| count.is_none())
        .map(|&(node, _)| node)
        .collect()
}

/// The client data the item windows read, over `fixture`.
fn item_data<'a>(
    fixture: &'a Fixture,
    player: &'a crate::items::core::Player,
    options: &'a Options<'a>,
) -> crate::items::core::Data<'a> {
    crate::items::core::Data {
        profile: fixture.profile.profile(),
        item_profile: Some(&fixture.profile),
        tables: &fixture.tables,
        catalog: &fixture.catalog,
        language: "en",
        player,
        rows: &fixture.rows,
        options,
    }
}

/// The item windows' frame input with the cursor at `(x, y)` and the given right button state.
fn ui_frame((x, y): (f64, f64), right: cs_ui::input::MouseButtonState) -> cs_ui::UiFrame {
    cs_ui::UiFrame {
        input: cs_ui::input::UiInput {
            cursor: Some(CursorPosition { x, y }),
            right,
            ..Default::default()
        },
        ..Default::default()
    }
}

// IWN-050, IWN-001, IWN-087: with the cursor still on a service copy cell holding one unit, a right click stages
// the unit, which empties the cell; from that frame on no item tooltip shows, though the bag copy still holds it.
#[test]
fn iwn_050_a_copy_cell_emptied_by_right_click_staging_shows_no_tooltip() {
    use crate::items::{core::Core, service::Service};
    use cs_ui::input::MouseButtonState;
    let fixture = Fixture::with_services(
        r#"
[iwn]
area_kinds = [{kind='service_copy', role='copy', window='item_service'}]
[iwn.services.fixture_seal]
cells = [{role=0, controls=['area_upgrade']}]
[tooltip]
lines = [{text='{ctx} {name}'}]
"#,
        SEAL_SERVICE,
    );
    let registry = registry_for(&["item_service", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/item_service".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='a_slot_0'\nkind='area'\narea_kind='service_copy'\nrect=[0,0,40,40]\n\
              [[root.children]]\nid='area_upgrade'\nkind='area'\narea_kind='service_input'\nrect=[50,0,90,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let player = crate::items::core::Player {
        hp: 1,
        ..Default::default()
    };
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    let inventory_message = ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![crate::session::messages::AreaSize {
            area: BAG.area,
            size: 4,
        }],
        slots: vec![entry(BAG, 19)],
    };
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&inventory_message);
    let mut core = Core::default();
    core.observe(&mut ui, &data, &inventory_message, None);
    let mut service = Service::default();
    service.observe(
        &mut core,
        &mut ui,
        &windows,
        &data,
        &ServerMessage::ServiceOpen { npc: 41, service: 1 },
        0.0,
    );
    let window = service.window().expect("the service window opens");
    let copy_cell = windows.control(&ui, "item_service", "a_slot_0").unwrap();
    let inventory = Inventory::default();
    let mut random = cs_world::effects::random::Pcg32::new(7, 1);
    let still = (20., 20.);
    let press = MouseButtonState {
        press: true,
        held: true,
        ..MouseButtonState::default()
    };
    let release = MouseButtonState {
        release: true,
        ..MouseButtonState::default()
    };
    let shown = Some("service Test armour");
    for (step, right, expected) in [
        ("hovering the copy cell", MouseButtonState::default(), shown),
        ("the right press", press, shown),
        ("the right release stages the unit", release, None),
        ("the cursor stays still", MouseButtonState::default(), None),
        ("and still", MouseButtonState::default(), None),
        ("and still", MouseButtonState::default(), None),
    ] {
        // One client frame as the world runtime runs it: the service window's input, then the tooltip.
        let frame = ui_frame(still, right);
        service.refresh(&core, &mut ui, &windows, &data);
        service.input(
            &mut core,
            &mut ui,
            &windows,
            &data,
            &frame,
            (0.0, &mut Mono, &mut random),
        );
        let drawn = service.drawn_cells(&core, &ui, &windows, &data);
        let empty = empty_nodes(&drawn);
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            still,
            None,
            Drawn {
                cells: Some((window, drawn)),
                ..Drawn::default()
            },
        );
        assert_eq!(
            lines.first().map(|(text, _)| text.as_str()),
            expected,
            "{step}: {lines:?}"
        );
        assert_eq!(
            empty.contains(&copy_cell),
            expected.is_none(),
            "{step}: the copy cell is empty"
        );
    }
    assert!(core.hand.is_none(), "a right click picks nothing");
    assert_eq!(
        tooltip.carried.get(BAG).map(|item| item.count),
        Some(1),
        "staging changes only the window, never the copy"
    );
}

// IWN-050, IWN-001: a trade bag cell whose only unit is offered shows no item, though the bag copy still holds it;
// with the cursor still on it, no item tooltip shows once the offer arrives, and it shows again when the offer goes.
#[test]
fn iwn_050_a_trade_bag_cell_emptied_by_an_offer_shows_no_tooltip() {
    use crate::{
        items::{core::Core, trade::Trade},
        session::messages::{TradeEntry, TradeSide},
    };
    let fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_copy', role='inv', area=1, window='trade'}]
[tooltip]
lines = [{text='{ctx} {name}'}]
"#,
    );
    let registry = registry_for(&["trade", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/trade".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_copy'\nrect=[0,0,40,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let window = windows.id("trade").unwrap();
    ui.show(window, true);
    let player = crate::items::core::Player::default();
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    let mut core = Core::default();
    let offers = |items: Vec<TradeEntry>| ServerMessage::TradeOffers {
        side: TradeSide::Own,
        items,
        money: 0,
    };
    let offered = TradeEntry {
        index: 0,
        inst: entry(BAG, 19).inst,
    };
    let inventory = Inventory::default();
    let bound = &windows.bindings("trade").unwrap().cells[0].control;
    let cell = windows.node(&ui, "trade", bound).unwrap();
    let shown = Some("trade Test armour");
    for (step, message, expected) in [
        (
            "the bag item",
            ServerMessage::Inventory {
                money: 0,
                weight: 0,
                capacity: 0,
                areas: vec![crate::session::messages::AreaSize {
                    area: BAG.area,
                    size: 4,
                }],
                slots: vec![entry(BAG, 19)],
            },
            shown,
        ),
        ("its only unit offered", offers(vec![offered]), None),
        ("the offer withdrawn", offers(Vec::new()), shown),
    ] {
        tooltip.observe(&message);
        core.observe(&mut ui, &data, &message, None);
        let drawn = core.drawn_counts(&Trade::cells(&ui, &windows, &data, &core));
        let empty = empty_nodes(&drawn);
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            None,
            Drawn {
                cells: Some((window, drawn)),
                ..Drawn::default()
            },
        );
        assert_eq!(
            lines.first().map(|(text, _)| text.as_str()),
            expected,
            "{step}: {lines:?}"
        );
        assert_eq!(
            empty,
            if expected.is_none() {
                vec![cell]
            } else {
                Vec::new()
            },
            "{step}"
        );
    }
}

// IWN-050, IWN-070: a storage cell shows the place `page × cells per page + cell number`, and the tooltip names the
// item drawn there. On the second page, cell 3 names the page-2 item, never the page-1 item at the same cell, and an
// empty page-2 cell shows no tooltip though its page-1 counterpart holds an item; with or without the window's empty
// cells (IWN-001).
#[test]
fn iwn_050_a_storage_cell_on_a_later_page_names_the_item_drawn_there() {
    use crate::items::{core::Core, storage::Storage};
    let fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='storage_cells', role='storage', window='storage'}]
[tooltip]
lines = [{text='{ctx} {name} {count:int}'}]
"#,
    );
    let registry = registry_for(&["storage", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    let mut storage_layout =
        "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,200,100]\n".to_owned();
    for cell in 0..4 {
        let left = cell * 50;
        storage_layout += &format!(
            "[[root.children]]\nid='cell_{cell}'\nkind='area'\narea_kind='storage_cells'\nrect=[{left},0,{},40]\n",
            left + 40
        );
    }
    ui.insert_layout(
        "ui/storage".into(),
        layout::read(storage_layout.as_bytes()).unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let player = crate::items::core::Player::default();
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    // Two pages of four cells: page 1 holds places 0 to 3, page 2 places 4 to 7.
    const AREA: u8 = 2;
    let stored = |index: u16, count: u32| {
        let mut slot = entry(Pos { area: AREA, index }, u64::from(index) + 100);
        slot.inst.count = count;
        slot
    };
    let open = ServerMessage::StorageOpen {
        npc: 41,
        area: AREA,
        size: 8,
        pages: 2,
        money: 0,
        slots: vec![stored(2, 2), stored(3, 3), stored(7, 7)],
    };
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    let mut core = Core::default();
    let mut storage = Storage::default();
    tooltip.observe(&open);
    core.observe(&mut ui, &data, &open, None);
    storage.observe(&mut core, &mut ui, &windows, &data, &open);
    let window = windows.id("storage").unwrap();
    assert!(
        ui.window(window).is_some_and(|window| window.visible()),
        "the storage window opens"
    );
    let inventory = Inventory::default();
    let cell = |number: f64| (number * 50. + 20., 20.);
    let mut shown: i16 = 1;
    for (page, hovered, expected) in [
        (1, 3., Some("storage Test armour 3")),
        (1, 2., Some("storage Test armour 2")),
        (2, 3., Some("storage Test armour 7")),
        (2, 2., None),
    ] {
        if page != shown {
            storage.step_page(&mut core, window, page - shown);
            shown = page;
        }
        let pages = source::Pages {
            storage: storage.page_view(&core).map(|(_, view)| view),
            ..source::Pages::default()
        };
        let drawn = core.drawn_counts(&storage.cells(&ui, &windows, &data, &core));
        for cells in [Some((window, drawn)), None] {
            let with_empty = cells.is_some();
            let lines = present_drawn(
                &mut tooltip,
                (&windows, &mut ui),
                &fixture,
                &inventory,
                cell(hovered),
                None,
                Drawn {
                    cells,
                    pages,
                    ..Drawn::default()
                },
            );
            assert_eq!(
                lines.first().map(|(text, _)| text.as_str()),
                expected,
                "page {page}, cell {hovered}, window's empty cells given: {with_empty}: {lines:?}"
            );
        }
    }
}

/// A service whose single input takes two units of a stack.
const PAIR_SERVICE: &str = r#"
[[row]]
id = 1
key = "fixture_pair"
inputs = [{ role = 0, key = "target", slots = 1, required = 1, accept = "true", one_per_place = false, count = 2 }]
outcomes = [{ id = 1, key = "done", animation = "none" }]
"#;

// IWN-050 (Q-1909), IWN-087: a stack of 5 with 2 units staged by a right click draws 3 in its copy cell, and the
// tooltip's `{count}` is that 3, not the bag's 5; it shows at once on the click's release, the cursor still (Q-2179;
// before, Q-1908 hid it until the cursor moved).
#[test]
fn iwn_050_a_partly_staged_copy_cell_tooltip_counts_the_units_the_cell_draws() {
    use crate::items::{core::Core, service::Service};
    use cs_ui::input::MouseButtonState;
    let fixture = Fixture::with_services(
        r#"
[iwn]
area_kinds = [{kind='service_copy', role='copy', window='item_service'}]
[iwn.services.fixture_pair]
cells = [{role=0, controls=['area_upgrade']}]
[tooltip]
lines = [{text='{ctx} {name} {count:int}'}]
"#,
        PAIR_SERVICE,
    );
    let registry = registry_for(&["item_service", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/item_service".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='a_slot_0'\nkind='area'\narea_kind='service_copy'\nrect=[0,0,40,40]\n\
              [[root.children]]\nid='area_upgrade'\nkind='area'\narea_kind='service_input'\nrect=[50,0,90,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let player = crate::items::core::Player {
        hp: 1,
        ..Default::default()
    };
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    let mut stack = entry(BAG, 19);
    stack.inst.count = 5;
    let inventory_message = ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![crate::session::messages::AreaSize {
            area: BAG.area,
            size: 4,
        }],
        slots: vec![stack],
    };
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&inventory_message);
    let mut core = Core::default();
    core.observe(&mut ui, &data, &inventory_message, None);
    let mut service = Service::default();
    service.observe(
        &mut core,
        &mut ui,
        &windows,
        &data,
        &ServerMessage::ServiceOpen { npc: 41, service: 1 },
        0.0,
    );
    let window = service.window().expect("the service window opens");
    let inventory = Inventory::default();
    let mut random = cs_world::effects::random::Pcg32::new(7, 1);
    let press = MouseButtonState {
        press: true,
        held: true,
        ..MouseButtonState::default()
    };
    let release = MouseButtonState {
        release: true,
        ..MouseButtonState::default()
    };
    let idle = MouseButtonState::default();
    for (step, point, right, expected) in [
        ("the whole stack", (20., 20.), idle, Some("service Test armour 5")),
        (
            "the right press",
            (20., 20.),
            press,
            Some("service Test armour 5"),
        ),
        (
            "the right release stages two units",
            (20., 20.),
            release,
            Some("service Test armour 3"),
        ),
        (
            "the cursor stays still",
            (20., 20.),
            idle,
            Some("service Test armour 3"),
        ),
        (
            "the cursor moves",
            (21., 20.),
            idle,
            Some("service Test armour 3"),
        ),
    ] {
        // One client frame as the world runtime runs it: the service window's input, then the tooltip.
        let frame = ui_frame(point, right);
        service.refresh(&core, &mut ui, &windows, &data);
        service.input(
            &mut core,
            &mut ui,
            &windows,
            &data,
            &frame,
            (0.0, &mut Mono, &mut random),
        );
        let drawn = service.drawn_cells(&core, &ui, &windows, &data);
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            point,
            None,
            Drawn {
                cells: Some((window, drawn)),
                ..Drawn::default()
            },
        );
        assert_eq!(
            lines.first().map(|(text, _)| text.as_str()),
            expected,
            "{step}: {lines:?}"
        );
    }
    assert_eq!(
        tooltip.carried.get(BAG).map(|item| item.count),
        Some(5),
        "staging changes only the window, never the copy"
    );
}

// IWN-050 (Q-1909): a trade bag stack of 5 with 2 units offered draws 3, and the tooltip's `{count}` is that 3, not
// the bag's 5; it is 5 again once the offer is withdrawn.
#[test]
fn iwn_050_a_partly_offered_trade_bag_cell_tooltip_counts_the_units_the_cell_draws() {
    use crate::{
        items::{core::Core, trade::Trade},
        session::messages::{TradeEntry, TradeSide},
    };
    let fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_copy', role='inv', area=1, window='trade'}]
[tooltip]
lines = [{text='{ctx} {name} {count:int}'}]
"#,
    );
    let registry = registry_for(&["trade", "item_info"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/trade".into(),
        layout::read(
            b"format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_copy'\nrect=[0,0,40,40]\n",
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let window = windows.id("trade").unwrap();
    ui.show(window, true);
    let player = crate::items::core::Player::default();
    let options = Options::from_profile(fixture.profile.profile());
    let data = item_data(&fixture, &player, &options);
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    let mut core = Core::default();
    let mut stack = entry(BAG, 19);
    stack.inst.count = 5;
    let mut offered = stack.inst.clone();
    offered.count = 2;
    let offers = |items: Vec<TradeEntry>| ServerMessage::TradeOffers {
        side: TradeSide::Own,
        items,
        money: 0,
    };
    let inventory = Inventory::default();
    for (step, message, expected) in [
        (
            "the whole stack",
            ServerMessage::Inventory {
                money: 0,
                weight: 0,
                capacity: 0,
                areas: vec![crate::session::messages::AreaSize {
                    area: BAG.area,
                    size: 4,
                }],
                slots: vec![stack.clone()],
            },
            "trade Test armour 5",
        ),
        (
            "two units offered",
            offers(vec![TradeEntry {
                index: 0,
                inst: offered.clone(),
            }]),
            "trade Test armour 3",
        ),
        ("the offer withdrawn", offers(Vec::new()), "trade Test armour 5"),
    ] {
        tooltip.observe(&message);
        core.observe(&mut ui, &data, &message, None);
        let drawn = core.drawn_counts(&Trade::cells(&ui, &windows, &data, &core));
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            None,
            Drawn {
                cells: Some((window, drawn)),
                ..Drawn::default()
            },
        );
        assert_eq!(
            lines.first().map(|(text, _)| text.as_str()),
            Some(expected),
            "{step}: {lines:?}"
        );
    }
}

// IWN-057 (Q-2025): the repair tooltip shows the repair price signed. Above the maximum it is negative: ISV-140's
// default ⌈600 × (100 − 133) ÷ 100 × 50 ÷ 100 ÷ 2⌉ = −49, or a shared `repair_price` rule's negative result.
#[test]
fn iwn_057_q2025_repair_tooltip_shows_the_price_signed() {
    use crate::items::{
        checks::CheckInputs,
        core::{Copy, Player},
    };
    let mut fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [{kind='bag_cells', role='inv', area=1, window='inventory'}]
"#,
    );
    price_item(&mut fixture);
    let mut slot = entry(BAG, 19);
    slot.inst.durability = 133;
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&ServerMessage::Inventory {
        money: 5_000,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![slot.clone()],
    });
    let registry = registry_for(&["inventory", "item_info", "repair_tip"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    ui.insert_layout(
        "ui/inventory".into(),
        layout::read(
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
             [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='bag_cells'\nrect=[0,0,40,40]\n"
                .as_bytes(),
        )
        .unwrap(),
    );
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut repair =
        String::from("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,130,90]\n");
    for (index, id) in [
        "string_title",
        "string_dur_max",
        "string_dur_current",
        "string_repairgold",
    ]
    .into_iter()
    .enumerate()
    {
        let top = index * 17;
        repair += &format!(
            "[[root.children]]\nid='{id}'\nkind='text'\nfont={{role='ui',size=11}}\nrect=[0,{top},120,{}]\n",
            top + 17
        );
    }
    ui.insert_layout("ui/repair_tip".into(), layout::read(repair.as_bytes()).unwrap());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    ui.show(windows.id("inventory").unwrap(), true);
    let mut inventory = Inventory::default();
    let rules = std::sync::Arc::new(client_host(
        "return { repair_price = function(c, item, instance) return item.durability_max - instance.durability end }",
    ));
    let copy = Copy {
        money: 5_000,
        money_known: true,
        areas: BTreeMap::from([(BAG.area, 4)]),
        slots: [((BAG.area, BAG.index), slot.inst.clone())].into(),
        ..Copy::default()
    };
    let options = Options::from_profile(fixture.profile.profile());
    let scripted = Player {
        checks: CheckInputs {
            host: Some(rules.clone()),
            ..CheckInputs::default()
        },
        ..Player::default()
    };
    open_repair(
        &mut tooltip,
        &mut inventory,
        (&windows, &mut ui),
        &fixture,
        &options,
    );
    let repair_tip = windows.id("repair_tip").unwrap();
    for (case, player, expected) in [
        ("default", None, "Price -49"),
        ("scripted", Some(&scripted), "Price -33"),
    ] {
        ui.hide_immediately(repair_tip);
        let data = player.map(|player| item_data(&fixture, player, &options));
        present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            None,
            Drawn {
                prices: data.as_ref().map(|data| Prices { data, copy: &copy }),
                ..Drawn::default()
            },
        );
        let window = ui.window(repair_tip).filter(|window| window.visible());
        let node = window.and_then(|window| {
            let node = windows.control(&ui, "repair_tip", "string_repairgold")?;
            window.tree.node(node)
        });
        let price = node.and_then(|node| node.text.clone()).unwrap_or_default();
        assert_eq!(price, expected, "{case}");
        // A negative price is never short of money, whatever is carried.
        let colour = node.and_then(|node| match &node.kind {
            layout::NodeKind::Text(text) => Some(text.colour),
            _ => None,
        });
        assert_eq!(colour, Some(fixture.settings.repair_price_colour), "{case}");
    }
}

/// `RepairOpen` (40, at 50 %) as the client takes it: the inventory enters repair mode (IWN-027, IWN-064), which the
/// tooltips read, and the tooltip sources see the message too.
fn open_repair(
    tooltip: &mut Tooltip,
    inventory: &mut Inventory,
    (windows, ui): (&Windows, &mut WindowManager),
    fixture: &Fixture,
    options: &Options<'_>,
) {
    let open = ServerMessage::RepairOpen {
        npc: 40,
        price_percent: 50,
    };
    tooltip.observe(&open);
    let player = crate::items::core::Player::default();
    let data = item_data(fixture, &player, options);
    inventory.observe(
        &mut crate::items::core::Core::default(),
        ui,
        windows,
        &data,
        &open,
    );
    assert_eq!(inventory.repair_percent(), Some(50));
}

/// Prices the fixture's item at 600 with a durability maximum of 100.
fn price_item(fixture: &mut Fixture) {
    let definitions = engine_tables().unwrap();
    let mut items = TableBuilder::new(definitions.get("items").unwrap());
    assert!(
        items.push_row(
            RowInput::new(())
                .with("id", ITEM)
                .with("name", "items.test_name")
                .with("category", "armour")
                .with("price", 600u64)
                .with("durability_max", 100u32)
        )
    );
    let items = items.finish(&NoResolver).unwrap();
    let items = fixture
        .profile
        .profile()
        .tables()
        .open("items", items.bytes())
        .unwrap();
    fixture.tables.insert("items".into(), items);
}

// T-IWN-06 (IWN-051, IWN-057, ISV-140, Q-1965): a shop's bag copy shows `{sell_price}` from the package's shared
// `sell_price` rule and repair mode shows `{repair_price}` from its shared `repair_price`, each run with the item and
// instance the server would pass; with no rule in the package, or without the client's price inputs, both are
// ISV-140's defaults (600 ÷ 4, and ⌈600 × 60 ÷ 100 × 50 ÷ 100 ÷ 2⌉).
#[test]
fn t_iwn_06_sell_and_repair_tooltips_quote_the_shared_price_rules() {
    use crate::items::{
        checks::CheckInputs,
        core::{Copy, Player},
    };
    let mut fixture = Fixture::new(
        r#"
[iwn]
area_kinds = [
    {kind='bag_cells', role='inv', area=1, window='inventory'},
    {kind='bag_copy', role='inv', area=1, window='shop'},
]
[tooltip]
lines = [{text='{name}', style='title'}, {when='ctx = shop_sell', text='Sell {sell_price}'}]
"#,
    );
    price_item(&mut fixture);
    let mut slot = entry(BAG, 19);
    slot.inst.durability = 40;
    let mut tooltip = Tooltip::new(fixture.profile.profile());
    tooltip.observe(&ServerMessage::Inventory {
        money: 5_000,
        weight: 0,
        capacity: 0,
        areas: vec![],
        slots: vec![slot.clone()],
    });
    let registry = registry_for(&["inventory", "shop", "item_info", "repair_tip"]);
    let mut ui = WindowManager::new(registry.clone(), [800, 600], UiScale::default()).unwrap();
    for (name, kind) in [("inventory", "bag_cells"), ("shop", "bag_copy")] {
        let text = format!(
            "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
             [[root.children]]\nid='cell_0'\nkind='area'\narea_kind='{kind}'\nrect=[0,0,40,40]\n"
        );
        ui.insert_layout(format!("ui/{name}"), layout::read(text.as_bytes()).unwrap());
    }
    ui.insert_layout("ui/item_info".into(), item_info_layout());
    let mut repair =
        String::from("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,130,90]\n");
    for (index, id) in [
        "string_title",
        "string_dur_max",
        "string_dur_current",
        "string_repairgold",
    ]
    .into_iter()
    .enumerate()
    {
        let top = index * 17;
        repair += &format!(
            "[[root.children]]\nid='{id}'\nkind='text'\nfont={{role='ui',size=11}}\nrect=[0,{top},120,{}]\n",
            top + 17
        );
    }
    ui.insert_layout("ui/repair_tip".into(), layout::read(repair.as_bytes()).unwrap());
    let mut windows = Windows::default();
    windows.register(
        &mut ui,
        Layouts::new(fixture.profile.profile(), |name| fixture.tables.get(name)),
        1,
        &registry,
    );
    let mut inventory = Inventory::default();
    let rules = std::sync::Arc::new(client_host(
        r#"
        return {
            sell_price = function(character, item, instance)
                assert(item.id == 91 and instance.serial == 19 and instance.durability == 40)
                return item.price // 6
            end,
            repair_price = function(character, item, instance, price_percent)
                assert(item.id == 91 and instance.serial == 19 and character.money == 5000)
                return (item.durability_max - instance.durability) * price_percent // 10
            end,
        }
        "#,
    ));
    let other_rule = std::sync::Arc::new(client_host(
        "return { attack_distance = function(attacker, target) return 7 end }",
    ));
    let copy = Copy {
        money: 5_000,
        money_known: true,
        areas: BTreeMap::from([(BAG.area, 4)]),
        slots: [((BAG.area, BAG.index), slot.inst.clone())].into(),
        ..Copy::default()
    };
    let options = Options::from_profile(fixture.profile.profile());
    let player = |host: &std::sync::Arc<Mutex<ScriptHost>>| Player {
        checks: CheckInputs {
            host: Some(host.clone()),
            ..CheckInputs::default()
        },
        ..Player::default()
    };
    let scripted = player(&rules);
    let unscripted = player(&other_rule);
    let shown = |ui: &mut WindowManager, name: &str| {
        for other in ["inventory", "shop"] {
            let id = windows.id(other).unwrap();
            if other == name {
                ui.show(id, true);
            } else {
                ui.hide_immediately(id);
            }
        }
    };

    shown(&mut ui, "shop");
    tooltip.observe(&ServerMessage::ShopOpen {
        npc: 40,
        shop: 3,
        currency: 0,
        tax_percent: 0,
        pages: 1,
        page_size: 4,
        entries: vec![],
        grant: None,
    });
    for (case, player, expected) in [
        ("scripted", Some(&scripted), "Sell 100"),
        ("no rule", Some(&unscripted), "Sell 150"),
        ("no price inputs", None, "Sell 150"),
    ] {
        let data = player.map(|player| item_data(&fixture, player, &options));
        let lines = present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            None,
            Drawn {
                // IWN-062: the shop window holds the open shop, on its first page.
                pages: source::Pages {
                    shop: Some(0),
                    ..source::Pages::default()
                },
                prices: data.as_ref().map(|data| Prices { data, copy: &copy }),
                ..Drawn::default()
            },
        );
        let lines: Vec<_> = lines.into_iter().map(|(text, _)| text).collect();
        assert_eq!(lines, ["Test armour", expected], "{case}");
    }

    shown(&mut ui, "inventory");
    open_repair(
        &mut tooltip,
        &mut inventory,
        (&windows, &mut ui),
        &fixture,
        &options,
    );
    let repair_tip = windows.id("repair_tip").unwrap();
    for (case, player, expected) in [
        ("scripted", Some(&scripted), "Price 300"),
        ("no rule", Some(&unscripted), "Price 90"),
        ("no price inputs", None, "Price 90"),
    ] {
        ui.hide_immediately(repair_tip);
        let data = player.map(|player| item_data(&fixture, player, &options));
        present_drawn(
            &mut tooltip,
            (&windows, &mut ui),
            &fixture,
            &inventory,
            (20., 20.),
            None,
            Drawn {
                prices: data.as_ref().map(|data| Prices { data, copy: &copy }),
                ..Drawn::default()
            },
        );
        let window = ui.window(repair_tip).filter(|window| window.visible());
        let price = window
            .and_then(|window| {
                let node = windows.control(&ui, "repair_tip", "string_repairgold")?;
                window.tree.node(node)?.text.clone()
            })
            .unwrap_or_default();
        assert_eq!(price, expected, "{case}");
    }
}
