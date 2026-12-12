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
    items::inventory::Inventory,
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
                "name='tooltip-test'\nversion='1.0.0'\nprofile_api='1.4'",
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
                "name='tooltip-test'\nversion='1.0.0'\nprofile_api='1.18'\n[parts]\nvalues=['item_extras_ui']",
            )
            .with("profile/ui/item_extras.toml", seal)
        } else {
            source
        };
        let profile = ItemProfile::load(&source, &profile_schema().unwrap(), &definitions).unwrap();
        let tables = BTreeMap::from([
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
        let mut catalog = Catalog::new("en").unwrap();
        for (language, bonus) in [
            ("en", "Bonus {value:int:grouped}"),
            ("fr-ca", "Prime {value:int:grouped}"),
        ] {
            let content = format!(
                "'items.bonus'={bonus:?}\n'items.detail'='Last'\n'items.test_name'='Test armour'\n'items.extra_name'='{language}'\n'items.test_race'='Sample Race'\n'items.test_class'='Sample Class'\n'items.attack_power'='Attack Power : {{value:int}}'\n'items.required_dex'='Required Dexterity : {{value:int}} '\n"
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
        let hovered = view.hover_on_page(&windows, &ui, id, point, &[], 0).unwrap();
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
            "name='name-test'\nversion='1.0.0'\nprofile_api='1.4'\n[parts]\nvalues=['items']",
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
            shop_page: 0,
            seals: &HashMap::new(),
            inventory,
            rules,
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
            message_box: false,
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
