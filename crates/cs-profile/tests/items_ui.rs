//! IWN-100, ISV-081 and ARCH-040 acceptance for item-window profile data.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_formats::strings;
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{
        self,
        items_ui::{
            self, CountDisplay, InventoryPreview, ItemMode, ItemString, Options, PreviewFilter, Rows,
            Settings,
        },
        merchant_profile::PreviewLight,
    },
    items::condition::{Condition, Context, FieldKind, Value},
};

const ENGLISH: &str = "strings/en/items.toml";
const REQUIRED: &str = "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'";

fn load(source: &MemorySource) -> Result<Profile, cs_profile::LoadError> {
    Profile::load(
        source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

fn source(values: &str) -> MemorySource {
    MemorySource::new()
        .with(
            MANIFEST_ID,
            "name = 'items-test'\nversion = '1.0.0'\nprofile_api = '3.0'",
        )
        .with(items_ui::FILE, values)
        .with(ENGLISH, REQUIRED)
}

#[test]
fn q1031_iwn_014_accepts_optional_request_scoped_failure_strings() {
    let extra = "\"items.code.repair\"='Repair refused'\n\"items.code.repair.failed\"='Repair failed'\n";
    let source = source("").with(ENGLISH, format!("{extra}{REQUIRED}"));
    assert!(load(&source).is_ok());
    let table = strings::parse_source("en", "items", format!("{extra}{REQUIRED}").as_bytes()).unwrap();
    assert_eq!(table.get("items.code.repair"), Some("Repair refused"));
    assert_eq!(table.get("items.code.repair.failed"), Some("Repair failed"));
}

#[test]
fn iwn_100_audit_options_accept_typed_rules_and_reject_unknown_keys() {
    use items_ui::CellRole;
    let values = r#"
[iwn]
loot.offset = [-12, 25]
shop.right_click_buy = false
shop.right_click_sell = true
storage.right_click_move = true
storage.swap = false
page_keys.prev = ["PageUp"]
page_keys.next = ["PageDown"]
page_wheel = true
tints = [{ when = "durability = 0", colour = 123, roles = ["inv", "trade_partner"] }]
inventory.right_click = [{ when = "area = 1 & use_skill != null", action = "hotkey" }]
"#;
    let profile = load(&source(values)).unwrap();
    assert_eq!(Options::from_profile(&profile).loot_offset, [-12, 25]);
    let rows = Rows::from_profile(&profile);
    assert_eq!(rows.tints[0].roles, [CellRole::Inv, CellRole::TradePartner]);
    assert!(
        profile
            .item_conditions()
            .get("area = 1 & use_skill != null")
            .is_some()
    );
    assert!(
        load(&source(&values.replace("PageUp", "MissingKey")))
            .unwrap_err()
            .to_string()
            .contains("iwn.page_keys.prev")
    );
}

#[test]
fn q1038_tooltip_rows_take_a_part_and_compare_with_player_money() {
    let profile = load(&source(
        r#"
[tooltip]
lines = [
    { when = "true", text = "{name}" },
    { when = "true", rule = true, part = "line25" },
    { when = "ctx = shop_buy", text = "{buy_price}", colours = [{ when = "buy_price > player.money", colour = 4294917180 }] },
]
"#,
    ))
    .unwrap();
    let rows = items_ui::Rows::from_profile(&profile);
    assert_eq!(rows.tooltip_lines[1].part, "line25");
    assert_eq!(rows.tooltip_lines[0].part, "");
    let long = source("[tooltip]\nlines = [{ rule = true, part = '0123456789012345678901234567890123' }]\n");
    assert!(load(&long).is_err());
}

#[test]
fn iwn_100_defaults_and_typed_overrides() {
    let profile = load(&source("")).unwrap();
    assert_eq!(Settings::default(), Settings::from_profile(&profile));
    let options = Options::from_profile(&profile);
    assert_eq!(options.icon_uv, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(options.repair_no_money_colour, 0xffff_3b3b);
    assert_eq!(options.trade_money_start, None);
    assert_eq!(options.loot_money_icon_item, None);
    assert_eq!(options.inventory_blocked_by, ["trade"]);
    assert_eq!(options.inventory_close_only_with, ["shop", "storage"]);
    assert_eq!(options.hotkey_item_mode, ItemMode::Item);
    let rows = Rows::from_profile(&profile);
    assert_eq!(rows.count_rules[0].show, CountDisplay::Count);
    assert_eq!(rows.tints[0].colour, 0x64c8_1414);
    assert_eq!(rows.tooltip_lines[0].text, "{name}");
    assert!(rows.tooltip_lines[1].tail && rows.tooltip_lines[1].split);
    assert_eq!(rows.tooltip_styles["title"].size, 13.0);
    assert_eq!(rows.right_click.len(), 4);
    assert!(profile.item_conditions().get(options.hotkey_accept).is_some());

    let changed = load(&source(
        r#"
        [iwn]
        fail_colour = 0x01020304
        weight_divisor = 1000
        weight_decimals = 3
        cover_steps = 60
        reply_timeout = 60
        icon_uv = [0, 0.2, 0.8, 1]
        money_colours = [{ at_least = "18446744073709551615", colour = 42 }, { at_least = 0, colour = 24 }]
        [iwn.loot]
        money_icon_item = 4294967295
        [iwn.trade]
        money_start = "18446744073709551615"
        money_above = -2147483648
        money_icon_item = 123
        [iwn.services.sample]
        result_cells = ["first", "second"]
        prompts = { idle = "items.service.idle", rolling = "items.service.rolling" }
        roulette = { "123" = [321] }
        [tooltip]
        max_lines = 1
        body_limit = { priced = 1, plain = 40 }
        [hotkeys]
        item_mode = "use_skill"
        shared_cooldown = 10
    "#,
    ))
    .unwrap();
    assert_eq!(Options::from_profile(&changed).repair_no_money_colour, 0x01020304);
    assert_eq!(Options::from_profile(&changed).trade_money_start, Some(u64::MAX));
    assert_eq!(Settings::from_profile(&changed).weight_divisor, 1_000);
    assert_eq!(Settings::from_profile(&changed).tooltip_max_lines, 1);
    assert_eq!(Options::from_profile(&changed).trade_money_icon_item, Some(123));
    assert_eq!(
        Options::from_profile(&changed).loot_money_icon_item,
        Some(u32::MAX)
    );
    assert_eq!(items_ui::Service::default().result_cells, ["a_result"]);
    let rows = Rows::from_profile(&changed);
    assert_eq!(rows.services["sample"].result_cells, ["first", "second"]);
    assert_eq!(rows.services["sample"].prompts.staged, None);
    assert_eq!(rows.services["sample"].roulette["123"], [321]);
    let colours = rows.money_colours;
    assert_eq!(items_ui::money_colour(&colours, u64::MAX), 42);
    assert_eq!(items_ui::money_colour(&colours, i64::MAX as u64), 24);
}

// IWN-096 (Q-1912): `iwn.loot.notice_item_colour` is a bool, false when absent.
#[test]
fn q1912_iwn_096_loot_notice_item_colour_defaults_to_false_and_parses() {
    let read = |values: &str| Settings::from_profile(&load(&source(values)).unwrap()).loot_notice_item_colour;
    assert!(!read(""));
    assert!(read("[iwn.loot]\nnotice_item_colour = true"));
    assert!(!read("[iwn.loot]\nnotice_item_colour = false"));
    assert!(
        load(&source("[iwn.loot]\nnotice_item_colour = 1"))
            .unwrap_err()
            .problems
            .iter()
            .any(|p| p.key.as_deref() == Some("iwn.loot.notice_item_colour"))
    );
}

// IWN-006 (Q-2247): a count row takes `opening`, a bool that defaults to false; any other type is refused.
#[test]
fn q2247_iwn_006_count_rows_take_an_opening_flag_that_defaults_to_false() {
    let read = |values: &str| Rows::from_profile(&load(&source(values)).unwrap()).count_rules;
    assert!(!read("")[0].opening, "the default row");
    let rows = read(
        "[iwn]\ncount_rules = [{ when = '', show = 'count', opening = true, hide_at_most = 0 }, \
         { when = '', show = 'count', opening = false }, { when = '', show = 'none' }]",
    );
    assert_eq!(
        rows.iter().map(|row| row.opening).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert_eq!(rows[0].hide_at_most, Some(0));
    for value in ["1", "'true'", "[true]"] {
        let error = load(&source(&format!(
            "[iwn]\ncount_rules = [{{ when = '', show = 'count', opening = {value} }}]"
        )))
        .unwrap_err();
        assert!(
            error.problems.iter().any(|p| p
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("iwn.count_rules"))),
            "opening = {value}: {error}"
        );
    }
}

// IWN-097 (Q-1932): `iwn.money_lines` takes a list of at most 16 `InventoryUpdate` reason names (default empty) and
// two colours (default white); an unknown reason name, a 17th entry or a colour that is not a u32 is refused.
#[test]
fn q1932_iwn_097_money_lines_default_parse_and_validate() {
    let profile = load(&source("")).unwrap();
    let settings = Settings::from_profile(&profile);
    assert!(Options::from_profile(&profile).money_line_reasons.is_empty());
    assert_eq!(
        (settings.money_line_gain_colour, settings.money_line_loss_colour),
        (0xffff_ffff, 0xffff_ffff)
    );
    let profile = load(&source(
        "[iwn.money_lines]\nreasons = ['seal', 'fee', 'script', 'quest']\ngain_colour = 0xFF6565FF\nloss_colour = 0xFFFF3B3B",
    ))
    .unwrap();
    let settings = Settings::from_profile(&profile);
    assert_eq!(
        Options::from_profile(&profile).money_line_reasons,
        ["seal", "fee", "script", "quest"]
    );
    assert_eq!(
        (settings.money_line_gain_colour, settings.money_line_loss_colour),
        (0xff65_65ff, 0xffff_3b3b)
    );
    let every = items_ui::INVENTORY_REASONS
        .iter()
        .take(16)
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>();
    assert!(
        load(&source(&format!(
            "[iwn.money_lines]\nreasons = [{}]",
            every.join(", ")
        )))
        .is_ok()
    );
    let seventeen = items_ui::INVENTORY_REASONS
        .iter()
        .take(17)
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>();
    for (values, key) in [
        ("reasons = ['seal', 'gold']", "iwn.money_lines.reasons"),
        (
            &format!("reasons = [{}]", seventeen.join(", ")) as &str,
            "iwn.money_lines.reasons",
        ),
        ("gain_colour = -1", "iwn.money_lines.gain_colour"),
        ("loss_colour = 'red'", "iwn.money_lines.loss_colour"),
    ] {
        let error = load(&source(&format!("[iwn.money_lines]\n{values}"))).unwrap_err();
        assert!(
            error.problems.iter().any(|p| p.key.as_deref() == Some(key)),
            "{values}: {error}"
        );
    }
    for (string, id) in [
        (ItemString::MoneyGained, "items.money.gained"),
        (ItemString::MoneyLost, "items.money.lost"),
    ] {
        let descriptor = string.descriptor();
        assert_eq!(
            (descriptor.id, descriptor.placeholders, descriptor.optional),
            (id, &["amount"][..], true)
        );
    }
}

#[test]
fn iwn_023_preview_defaults_overrides_and_limits() {
    let profile = load(&source("")).unwrap();
    assert_eq!(
        InventoryPreview::from_profile(&profile).unwrap(),
        InventoryPreview {
            fit: 1.15,
            fit_form: 1.5,
            pitch: 11.31,
            turn: -20.0,
            filter: PreviewFilter::Point,
            light: PreviewLight {
                position: [0.0, 2.0, 10.0],
                colour: 0xffdc_ffdc,
                attenuation: 0.5,
                range: 100.0,
            },
        }
    );

    let values = |fit: &str, fit_form: &str, attenuation: &str, range: &str| {
        format!(
            "[iwn.preview]\nfit = {fit}\nfit_form = {fit_form}\npitch = 8\nturn = 5\n\
             [iwn.preview.light]\nposition = [1, 2, 3]\ncolour = 0xff112233\n\
             attenuation = {attenuation}\nrange = {range}"
        )
    };
    let profile = load(&source(&values("1.25", "2", "0.25", "50"))).unwrap();
    let preview = InventoryPreview::from_profile(&profile).unwrap();
    assert_eq!(
        [preview.fit, preview.fit_form, preview.pitch, preview.turn],
        [1.25, 2.0, 8.0, 5.0]
    );
    assert_eq!(preview.light.position, [1.0, 2.0, 3.0]);
    assert_eq!(preview.light.colour, 0xff112233);
    assert_eq!(preview.light.attenuation, 0.25);
    assert_eq!(preview.light.range, 50.0);

    for (key, value) in [
        ("fit", values("0", "2", "0.25", "50")),
        ("fit_form", values("1.25", "-1", "0.25", "50")),
        ("attenuation", values("1.25", "2", "0", "50")),
        ("range", values("1.25", "2", "0.25", "-1")),
    ] {
        let error = load(&source(&value)).unwrap_err();
        assert!(
            error.problems.iter().any(|problem| {
                problem.file == items_ui::FILE
                    && problem.key.as_deref() == Some("iwn.preview")
                    && problem.kind.to_string().contains(&format!("field `{key}`:"))
            }),
            "{error}"
        );
    }
}

/// IWN-023, Q-2030: `iwn.preview.filter` is `point` by default, may be `linear`, and refuses anything else; a
/// preview table written without it keeps the default.
#[test]
fn iwn_023_preview_filter_defaults_to_point_and_accepts_linear_only() {
    let filter = |values: &str| {
        load(&source(values)).map(|profile| InventoryPreview::from_profile(&profile).unwrap().filter)
    };
    assert_eq!(filter("").unwrap(), PreviewFilter::Point);
    let table = |filter: &str| {
        format!(
            "[iwn.preview]\nfit = 1.25\nfit_form = 2\npitch = 8\nturn = 5\n{filter}\n\
             [iwn.preview.light]\nposition = [1, 2, 3]\ncolour = 0xff112233\nattenuation = 0.25\nrange = 50"
        )
    };
    assert_eq!(filter(&table("")).unwrap(), PreviewFilter::Point);
    assert_eq!(filter(&table("filter = 'point'")).unwrap(), PreviewFilter::Point);
    assert_eq!(
        filter(&table("filter = 'linear'")).unwrap(),
        PreviewFilter::Linear
    );
    for value in ["'anisotropic'", "'Point'", "1"] {
        let error = filter(&table(&format!("filter = {value}"))).unwrap_err();
        assert!(
            error.problems.iter().any(|problem| {
                problem.file == items_ui::FILE
                    && problem.key.as_deref() == Some("iwn.preview")
                    && problem.kind.to_string().contains("field `filter`:")
            }),
            "{value}: {error}"
        );
    }
}

#[test]
fn fam_100_service_result_row_and_legacy_result_cells() {
    let inputs = (0..8)
        .map(|role| format!("{{role={role},controls=['input']}}"))
        .collect::<Vec<_>>()
        .join(",");
    let result = "{role='result',controls=['preview','outcome']}";
    let profile = load(&source(&format!(
        "[iwn.services.sample]\ncells=[{inputs},{result}]\nresult_cells=['legacy']\n[iwn.services.legacy]\nresult_cells=['old_area']"
    )))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    assert_eq!(rows.services["sample"].cells.len(), 9);
    assert_eq!(
        rows.services["sample"].cells[0].role,
        items_ui::ServiceCellRole::Input(0)
    );
    assert_eq!(rows.services["sample"].result_controls(), ["preview", "outcome"]);
    assert_eq!(rows.services["legacy"].result_controls(), ["old_area"]);

    for cells in [
        format!("{result},{result}"),
        format!("{inputs},{{role=8,controls=['extra']}}"),
        "{role='output',controls=['area']}".into(),
        "{role=16,controls=['area']}".into(),
    ] {
        assert!(
            load(&source(&format!("[iwn.services.sample]\ncells=[{cells}]"))).is_err(),
            "{cells}"
        );
    }
}

#[test]
fn iwn_100_rejects_invalid_values_with_file_and_key() {
    for (key, value) in [
        ("iwn.icon_uv", "[0,1,1]"),
        ("iwn.icon_uv", "[0,1,1,1.01]"),
        ("iwn.weight_divisor", "0"),
        ("iwn.weight_divisor", "1001"),
        ("iwn.weight_decimals", "4"),
        ("iwn.reply_timeout", "0.999"),
        ("iwn.reply_timeout", "61"),
        ("iwn.inventory.bag_confirm", "1"),
        ("iwn.cursor_repair", "'unknown'"),
        ("iwn.inventory.right_click", "[{when='true',action='bad'}]"),
        ("iwn.area_kinds", "[{kind='test',role='bad'}]"),
        ("iwn.trade.money_start", "'18446744073709551616'"),
        ("iwn.trade.money_start", "-1"),
        ("iwn.cover_steps", "0"),
        ("iwn.cover_steps", "61"),
        ("iwn.fail_colour", "4294967296"),
        ("iwn.durability.warn_below", "1.001"),
        ("tooltip.max_lines", "41"),
        ("tooltip.body_limit", "{priced=0,plain=40}"),
        ("tooltip.styles", "{bad={size=-1}}"),
        ("hotkeys.item_mode", "'all'"),
        ("hotkeys.shared_cooldown", "10.001"),
        ("iwn.roulette_step", "0"),
        ("iwn.service_frame", "0"),
        ("iwn.cover_step", "0"),
        ("iwn.trade.money_icon_item", "4294967296"),
        ("iwn.loot.money_icon_item", "4294967296"),
        ("iwn.area_kinds", "[{kind='test',role='loot',cells=[0,0]}]"),
        ("iwn.services", "{test={cells=[{role=0,controls=[]}]}}"),
        ("iwn.services", "{test={roulette={'0123'=[1]}}}"),
        ("iwn.unknown", "true"),
    ] {
        let error = load(&source(&format!("{key} = {value}"))).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == items_ui::FILE
                    && p.key.as_deref().is_some_and(|found| found.starts_with(key))),
            "{key}: {error}"
        );
    }
    let tints = vec!["{when='true',colour=1}"; 17].join(",");
    let error = load(&source(&format!("iwn.tints = [{tints}]"))).unwrap_err();
    assert!(error.to_string().contains("iwn.tints"));
    let repeated = load(&source(
        "iwn.windows.inventory.ids = {btn_close='a', BTN_CLOSE='b'}",
    ))
    .unwrap_err();
    assert!(repeated.to_string().contains("invalid or repeated control path"));
}

#[test]
fn iwn_100_load_enforces_only_the_required_english_strings() {
    let required: Vec<_> = ItemString::ALL
        .iter()
        .filter(|id| !id.descriptor().optional)
        .map(|id| id.id())
        .collect();
    assert_eq!(
        required,
        [
            "items.cannot_equip",
            "items.destroy_confirm",
            "items.count.quantity"
        ]
    );
    assert!(load(&source("")).is_ok());

    let missing = source("").with(ENGLISH, "items.cannot_equip = 'Cannot equip'");
    let errors = load(&missing).unwrap_err();
    for id in ["items.destroy_confirm", "items.count.quantity"] {
        assert!(
            errors
                .problems
                .iter()
                .any(|p| p.file == ENGLISH && p.key.as_deref() == Some(id))
        );
    }
    let table = strings::parse_source("en", "items", REQUIRED.as_bytes()).unwrap();
    let compiled = missing.with("strings/en/items.csstr", strings::write(&table).unwrap());
    assert!(load(&compiled).is_ok());
}

// IWN-022 (Q-2606): while `iwn.inventory.bag_confirm` is true the bag question's text `items.bag_confirm` is required,
// so a profile without it fails to load naming the key; with the switch off the text stays optional.
#[test]
fn iwn_022_q2606_bag_confirm_requires_its_text() {
    let on = "[iwn.inventory]\nbag_confirm = true\n";
    assert!(load(&source("[iwn.inventory]\nbag_confirm = false\n")).is_ok());
    let errors = load(&source(on)).unwrap_err();
    assert!(
        errors
            .problems
            .iter()
            .any(|p| p.file == ENGLISH && p.key.as_deref() == Some("items.bag_confirm")),
        "{errors}"
    );
    assert!(errors.to_string().contains("items.bag_confirm"), "{errors}");
    let with_text = source(on).with(
        ENGLISH,
        format!("items.bag_confirm = 'Equip this bag?'\n{REQUIRED}"),
    );
    assert!(load(&with_text).is_ok());
}

struct Sample;

impl Context for Sample {
    fn value(&self, key: &str) -> Option<Value<'_>> {
        Some(match key {
            "player.str" => Value::Int(19),
            "req_str" => Value::Int(24),
            "prop.age" => Value::Int(2),
            "count" => Value::Int(5),
            "category" => Value::Name("shield"),
            "ctx" => Value::Name("shop_sell"),
            "flags" => Value::List(vec![Value::Name("no_trade")]),
            "price" => Value::Int(i128::from(u64::MAX)),
            "slots" => Value::List(vec![Value::Int(3)]),
            "worn" => Value::Bool(true),
            "use_skill" => Value::Null,
            _ => return None,
        })
    }
}

fn fields(key: &str) -> Option<FieldKind> {
    Some(match key {
        "worn" => FieldKind::Bool,
        "flags" => FieldKind::Flags,
        "player.str" | "req_str" | "prop.age" | "count" | "category" | "ctx" | "price" | "slots"
        | "use_skill" | "familiar.level" => FieldKind::Value,
        _ => return None,
    })
}

#[test]
fn isv_081_condition_values_precedence_and_null() {
    for (text, expected) in [
        ("", true),
        ("false", false),
        ("worn | count < 3 & count = 0", true),
        ("worn & count <= 3 | player.str >= req_str", false),
        ("player.str < req_str & prop.age >= 2 & count > 4", true),
        ("category in [sword, shield] & category not in [armour]", true),
        ("ctx = shop_sell & flags has no_trade & slots != []", true),
        (
            "price = 18446744073709551615 & price < 18446744073709551616.0",
            true,
        ),
        ("use_skill = null", true),
        ("use_skill != null", false),
        ("use_skill != 1", false),
        ("count != null", true),
        ("familiar.level = null", false),
        ("familiar.level not in [1]", false),
    ] {
        assert_eq!(
            Condition::parse(text, fields).unwrap().evaluate(&Sample),
            expected,
            "{text}"
        );
    }
    for invalid in [
        "(worn)",
        "worn && true",
        "count =",
        "count()",
        "player.stamina > 0",
        "count not [1]",
        "count in 1",
        "count in [1,]",
        "ctx = 'shop_sell'",
        "unknown",
        "category has shield",
        "category = shield |",
        "count = NaN.",
    ] {
        assert!(Condition::parse(invalid, fields).is_err(), "{invalid}");
    }
}

#[test]
fn isv_081_bad_conditions_fail_profile_load() {
    for (key, value, expected) in [
        ("iwn.shop.sell_confirm", "'count > '", "iwn.shop.sell_confirm"),
        ("iwn.hotkey.accept", "'misspelt_column > 2'", "iwn.hotkey.accept"),
        (
            "iwn.services.test.refusals",
            "[{when='(count = 1)',text='items.service.not_accepted'}]",
            "iwn.services.test.refusals[0].when",
        ),
        (
            "iwn.services.test.text_when",
            "[{role=0,condition='misspelt'}]",
            "iwn.services.test.text_when[0].condition",
        ),
        (
            "iwn.status.lines",
            "[{control='test',text=[{when='stat.misspelt > 0',text='items.cannot_equip'}]}]",
            "iwn.status.lines[0].text[0].when",
        ),
    ] {
        let error = load(&source(&format!("{key} = {value}"))).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == items_ui::FILE && p.key.as_deref() == Some(expected)),
            "{error}"
        );
    }
}

#[test]
fn iwn_100_schema_defaults_and_types_cover_every_entry() {
    let mut schema = cs_profile::ProfileSchema::new();
    items_ui::register_profile(&mut schema).unwrap();
    let engine_schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let profile = Profile::load(&source(""), &engine_schema, &tables).unwrap();
    for entry in schema.entries() {
        assert_eq!(profile.get(&entry.name), Some(&entry.default), "{}", entry.name);
        let input = source(&format!("{} = 2026-01-01", entry.name));
        let error = Profile::load(&input, &engine_schema, &tables).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == items_ui::FILE && p.key.as_deref() == Some(entry.name.as_str())),
            "{}: {error}",
            entry.name
        );
    }
}

#[test]
fn isv_081_buff_marks_are_the_sks_058_status_states() {
    // A complete source: no deferred references, so only declared marks resolve.
    for mark in ["disarmed", "stunned", "blocks_stealth"] {
        let text = format!(
            "iwn.equip_checks = [{{ fail_when = 'player.mark.{mark}', text = 'items.cannot_equip' }}]"
        );
        let profile = load(&source(&text)).unwrap();
        assert!(
            profile
                .item_conditions()
                .get(&format!("player.mark.{mark}"))
                .is_some(),
            "{mark}"
        );
    }
    let error = load(&source(
        "iwn.equip_checks = [{ fail_when = 'player.mark.not_a_state', text = 'items.cannot_equip' }]",
    ))
    .unwrap_err();
    assert!(error.to_string().contains("player.mark.not_a_state"), "{error}");
}

#[test]
fn t_iwn_01_count_and_area_with_the_same_id_resolve_independently() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let profile = load(&source("iwn.windows.inventory.search = ['panel']")).unwrap();
    let mut layout = layout::read(
        br#"
        format = 1
        design_size = [1024, 768]
        [root]
        id = "inventory"
        kind = "window"
        rect = [0, 0, 100, 100]
        [[root.children]]
        id = "panel"
        kind = "window"
        rect = [0, 0, 60, 60]
        [[root.children.children]]
        id = "inv_0_3"
        kind = "area"
        area_kind = 0
        rect = [0, 0, 20, 20]
        [[root.children.children]]
        id = "inv_0_3"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 0, 20, 20]
        [[root.children]]
        id = "inv_0_4"
        kind = "area"
        area_kind = 0
        rect = [70, 0, 90, 20]
    "#,
    )
    .unwrap();
    let layouts = Layouts::new(&profile, |_| None);
    let bindings = layouts.resolve("inventory", &layout.root);
    assert_eq!(bindings.cells.len(), 1);
    let cell = &bindings.cells[0];
    assert_eq!(cell.index, 3);
    assert_eq!(cell.control, [0, 0]);
    assert_eq!(cell.count.as_deref(), Some([0, 1].as_slice()));
    layout.root.children[0].children.pop();
    let bindings = layouts.resolve("inventory", &layout.root);
    assert_eq!(bindings.cells.len(), 1);
    assert_eq!(bindings.cells[0].index, 3);
    assert_eq!(bindings.cells[0].count, None);
}

#[test]
fn map_783_written_mall_area_kinds_replace_only_the_mall_defaults() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let profile = load(&source(
        "iwn.area_kinds = [{window='mall', kind='offer', role='mall', offset=10}]",
    ))
    .unwrap();
    let defaults = load(&source("")).unwrap();
    let layouts = Layouts::new(&profile, |_| None);
    let default_layouts = Layouts::new(&defaults, |_| None);
    let layout = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
        [[root.children]]
        id = "mall_1"
        kind = "area"
        area_kind = "offer"
        rect = [0, 0, 20, 20]
        [[root.children]]
        id = "inv_bag_2"
        kind = "area"
        area_kind = "bag"
        rect = [20, 0, 40, 20]
    "#,
    )
    .unwrap();

    let mall = layouts.resolve("mall", &layout.root);
    assert_eq!(mall.cells.len(), 1);
    assert_eq!(mall.cells[0].index, 11);
    for window in ["inventory", "shop", "storage", "trade", "loot"] {
        let expected = default_layouts.resolve(window, &layout.root);
        assert_eq!(expected.cells.len(), 2);
        assert_eq!(layouts.resolve(window, &layout.root), expected);
    }
}

// IWN-088 (Q-2021): a service's `confirm` box is the shared screen box unless `confirm_at = "window"`, and a window
// box takes the layout of `confirm_layout_nation` when set (absent: the player's nation).
#[test]
fn iwn_088_q2021_confirm_at_and_layout_nation_default_parse_and_validate() {
    let profile = load(&source(
        "[iwn.services.plain]\nfinal_name = false\n\
         [iwn.services.boxed]\nconfirm_at = 'window'\nconfirm_layout_nation = 2\n\
         [iwn.services.own]\nconfirm_at = 'window'\n\
         [iwn.services.screen]\nconfirm_at = 'screen'",
    ))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    assert_eq!(rows.services["plain"].confirm_at, items_ui::ConfirmAt::Screen);
    assert_eq!(rows.services["plain"].confirm_layout_nation, None);
    assert_eq!(rows.services["boxed"].confirm_at, items_ui::ConfirmAt::Window);
    assert_eq!(rows.services["boxed"].confirm_layout_nation, Some(2));
    assert_eq!(rows.services["own"].confirm_at, items_ui::ConfirmAt::Window);
    assert_eq!(rows.services["own"].confirm_layout_nation, None);
    assert_eq!(rows.services["screen"].confirm_at, items_ui::ConfirmAt::Screen);
    assert_eq!(
        items_ui::Service::default().confirm_at,
        items_ui::ConfirmAt::Screen
    );
    for value in [
        "confirm_at = 'service'",
        "confirm_at = true",
        "confirm_layout_nation = 256",
        "confirm_layout_nation = -1",
        "confirm_layout_nation = '2'",
    ] {
        assert!(
            load(&source(&format!("[iwn.services.sample]\n{value}"))).is_err(),
            "{value} is refused"
        );
    }
}

// IWN-088 (Q-2506): `text_needed` names the line a service prints for an empty required or secret text; absent, the
// shared `items.service.text_needed`.
#[test]
fn iwn_088_q2506_text_needed_defaults_parses_and_validates() {
    let profile = load(&source(
        "[iwn.services.plain]\nfinal_name = false\n\
         [iwn.services.own]\ntext_needed = 'items.service.seal_text_needed'",
    ))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    let default = ItemString::ServiceTextNeeded.descriptor().id;
    assert_eq!(default, "items.service.text_needed");
    assert_eq!(items_ui::Service::default().text_needed, default);
    assert_eq!(rows.services["plain"].text_needed, default);
    assert_eq!(rows.services["own"].text_needed, "items.service.seal_text_needed");
    for value in [
        "text_needed = 'Enter a word'",
        "text_needed = ''",
        "text_needed = 42",
        "text_needed = ['items.service.text_needed']",
    ] {
        assert!(
            load(&source(&format!("[iwn.services.sample]\n{value}"))).is_err(),
            "{value} is refused"
        );
    }
}

// IWN-089A (Q-2414): `run` is absent by default; with it a service names 1 to 64 frames, and optionally the group that
// holds them and a cover.
#[test]
fn iwn_089a_q2414_service_run_defaults_parse_and_validate() {
    let profile = load(&source(
        "[iwn.services.plain]\nfinal_name = false\n\
         [iwn.services.grouped]\nrun = { frames = ['group_img_load_0', 'group_img_load_1'], group = 'group_fx', cover = 'img_cover' }\n\
         [iwn.services.bare]\nrun = { frames = ['panel/img_frame'] }",
    ))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    assert_eq!(items_ui::Service::default().run, None);
    assert_eq!(rows.services["plain"].run, None);
    let grouped = rows.services["grouped"].run.as_ref().unwrap();
    assert_eq!(grouped.frames, ["group_img_load_0", "group_img_load_1"]);
    assert_eq!(grouped.group.as_deref(), Some("group_fx"));
    assert_eq!(grouped.cover.as_deref(), Some("img_cover"));
    assert_eq!(
        grouped.frame_paths(),
        ["group_fx/group_img_load_0", "group_fx/group_img_load_1"]
    );
    assert_eq!(grouped.cover_paths(), ["img_cover", "group_fx/img_cover"]);
    let bare = rows.services["bare"].run.as_ref().unwrap();
    assert_eq!((bare.group.as_deref(), bare.cover.as_deref()), (None, None));
    assert_eq!(bare.frame_paths(), ["panel/img_frame"]);
    assert!(bare.cover_paths().is_empty());

    let most = vec!["'f'"; 64].join(",");
    assert!(
        load(&source(&format!(
            "[iwn.services.sample]\nrun = {{ frames = [{most}] }}"
        )))
        .is_ok()
    );
    let too_many = vec!["'f'"; 65].join(",");
    for value in [
        "{ frames = [] }".to_owned(),
        format!("{{ frames = [{too_many}] }}"),
        "{ group = 'group_fx' }".into(),
        "{ frames = 'group_img_load_0' }".into(),
        "{ frames = ['f'], cover = 3 }".into(),
        "{ frames = ['f'], speed = 2 }".into(),
    ] {
        assert!(
            load(&source(&format!("[iwn.services.sample]\nrun = {value}"))).is_err(),
            "{value} is refused"
        );
    }
}

// IWN-089A (Q-2544): a run's `fade` is 0 (the cover there and gone at once) unless set, and takes 0 to 20 steps.
#[test]
fn iwn_089a_q2544_run_fade_defaults_to_0_and_takes_0_to_20() {
    let profile = load(&source(
        "[iwn.services.plain]\nrun = { frames = ['f'] }\n\
         [iwn.services.fading]\nrun = { frames = ['f'], cover = 'img_cover', fade = 5 }\n\
         [iwn.services.most]\nrun = { frames = ['f'], fade = 20 }",
    ))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    let fade = |key: &str| rows.services[key].run.as_ref().unwrap().fade;
    assert_eq!((fade("plain"), fade("fading"), fade("most")), (0, 5, 20));
    for value in ["fade = 21", "fade = -1", "fade = '5'", "fade = 2.5"] {
        let text = format!("[iwn.services.sample]\nrun = {{ frames = ['f'], {value} }}");
        assert!(load(&source(&text)).is_err(), "{value} is refused");
    }
}

// IWN-089A (Q-2414): a run's group, cover and frames bind on the service's window as optional controls, the frames in
// their group and of any kind; without a run none of them is looked up.
#[test]
fn iwn_089a_q2414_run_controls_bind_in_their_group_and_are_optional() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let layout = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
        [[root.children]]
        id = "group_fx"
        kind = "window"
        rect = [0, 0, 50, 50]
        [[root.children.children]]
        id = "group_img_load_0"
        kind = "window"
        rect = [0, 0, 50, 50]
        [[root.children.children]]
        id = "group_img_load_1"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 0, 50, 50]
        [[root.children.children]]
        id = "img_cover"
        kind = "image"
        rect = [0, 0, 50, 50]
    "#,
    )
    .unwrap();
    let run = "run = { frames = ['group_img_load_0', 'group_img_load_1', 'group_img_load_2'], group = 'group_fx', cover = 'img_cover' }";
    let profile = load(&source(&format!("[iwn.services.sample]\n{run}"))).unwrap();
    let bindings = Layouts::new(&profile, |_| None).resolve("item_service", &layout.root);
    assert_eq!(bindings.controls["group_fx"], [vec![0]]);
    assert_eq!(bindings.controls["group_fx/group_img_load_0"], [vec![0, 0]]);
    assert_eq!(bindings.controls["group_fx/group_img_load_1"], [vec![0, 1]]);
    assert_eq!(bindings.controls["group_fx/img_cover"], [vec![0, 2]]);
    for absent in ["group_fx/group_img_load_2", "img_cover"] {
        assert!(!bindings.controls.contains_key(absent), "{absent}");
        assert!(!bindings.missing.contains(absent), "{absent} is optional");
    }

    let defaults = load(&source("[iwn.services.sample]\nfinal_name = false")).unwrap();
    let bindings = Layouts::new(&defaults, |_| None).resolve("item_service", &layout.root);
    assert!(
        bindings.controls.keys().all(|id| !id.starts_with("group_fx")),
        "{:?}",
        bindings.controls.keys()
    );
}

#[test]
fn service_presentation_rows_are_bounded_and_allow_silence() {
    let profile = load(&source(
        "iwn.services.sample.refusals = [{when='true',text='',colour=42}]\n\
         iwn.services.sample.failures = [{code='failed',when='state != 17',text=''},\
         {text='items.service.not_accepted',colour=43}]",
    ))
    .unwrap();
    let rows = Rows::from_profile(&profile);
    let service = &rows.services["sample"];
    assert_eq!(service.refusals[0].colour, Some(42));
    assert_eq!(service.failures[0].code.as_deref(), Some("failed"));
    assert_eq!(service.failures[0].colour, None);
    assert_eq!(service.failures[0].text, "");
    assert_eq!(service.failures[1].when, "");
    assert!(profile.item_conditions().get("state != 17").is_some());

    let too_many = vec!["{text=''}"; 33].join(",");
    for value in [
        "[{code='ok',text=''}]".into(),
        "[{code='unknown',text=''}]".into(),
        "[{when='state !=',text=''}]".into(),
        "[{text='',colour=4294967296}]".into(),
        "[{code='busy',text=''".into(),
        format!("[{too_many}]"),
    ] {
        assert!(load(&source(&format!("iwn.services.sample.failures = {value}"))).is_err());
    }
}

fn catalog(tables: &[(&str, &str)]) -> strings::Catalog {
    let mut catalog = strings::Catalog::new("en").unwrap();
    for (language, source) in tables {
        let table = strings::parse_source(language, "items", source.as_bytes()).unwrap();
        catalog
            .insert(
                &format!("strings/{language}/items.csstr"),
                strings::write(&table).unwrap(),
            )
            .unwrap();
    }
    catalog
}

// IWN-008, Q-1556: both keys are STR-002 string IDs whose defaults are built-in strings with IWN-008's texts.
#[test]
fn q1556_iwn_008_money_and_weight_texts_are_string_ids_with_built_in_defaults() {
    let mut schema = cs_profile::ProfileSchema::new();
    items_ui::register_profile(&mut schema).unwrap();
    for (key, id, text) in [
        ("iwn.money_text", items_ui::MONEY_TEXT, "{money:int:grouped}"),
        ("iwn.weight_text", items_ui::WEIGHT_TEXT, "{weight} / {capacity}"),
    ] {
        let entry = schema.entry(key).unwrap();
        assert_eq!(entry.ty, cs_profile::ValueType::StringId, "{key}");
        assert_eq!(entry.default, cs_profile::ProfileValue::Str(id.into()), "{key}");
        assert_eq!(items_ui::builtin_english(id), Some(text), "{key}");
        // A literal template is not a string ID any more.
        let error = load(&source(&format!("{key} = '{text}'"))).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == items_ui::FILE && p.key.as_deref() == Some(key)),
            "{key}: {error}"
        );
    }
    let settings = Settings::default();
    assert_eq!(settings.money_text, items_ui::MONEY_TEXT);
    assert_eq!(settings.weight_text, items_ui::WEIGHT_TEXT);

    // With no mounted string the built-in English text is the template, in any language.
    let profile = load(&source("")).unwrap();
    let empty = catalog(&[]);
    for language in ["en", "de"] {
        let money = items_ui::money_template(&profile, &empty, language);
        assert_eq!(
            (money.language, money.text.as_ref()),
            ("en", "{money:int:grouped}")
        );
        let weight = items_ui::weight_template(&profile, &empty, language);
        assert_eq!(
            (weight.language, weight.text.as_ref()),
            ("en", "{weight} / {capacity}")
        );
    }
    // A mounted string with the built-in ID replaces the built-in text.
    let mounted = catalog(&[(
        "en",
        "items.money_text = '{money:int} c'\nitems.weight_text = '{weight}|{capacity}'",
    )]);
    assert_eq!(
        items_ui::money_template(&profile, &mounted, "en").text,
        "{money:int} c"
    );
    assert_eq!(
        items_ui::weight_template(&profile, &mounted, "EN").text,
        "{weight}|{capacity}"
    );
}

// IWN-008, Q-1556: a profile naming its own strings gets them in the player's language, then the default language;
// an ID found nowhere shows bracketed (STR-004).
#[test]
fn q1556_iwn_008_profile_string_ids_resolve_through_the_catalog() {
    let profile = load(&source(
        "iwn.money_text = 'items.purse'\niwn.weight_text = 'items.load'",
    ))
    .unwrap();
    assert_eq!(Settings::from_profile(&profile).money_text, "items.purse");
    assert_eq!(Settings::from_profile(&profile).weight_text, "items.load");
    let strings = catalog(&[
        (
            "en",
            "items.purse = 'Purse {money:int:grouped}'\nitems.load = '{weight:float:1} of {capacity:float:1}'",
        ),
        ("fr-ca", "items.purse = 'Bourse {money:int:grouped}'"),
    ]);
    let money = items_ui::money_template(&profile, &strings, "fr-CA");
    assert_eq!(
        (money.language, money.text.as_ref()),
        ("fr-ca", "Bourse {money:int:grouped}")
    );
    let weight = items_ui::weight_template(&profile, &strings, "fr-CA");
    assert_eq!(
        (weight.language, weight.text.as_ref()),
        ("en", "{weight:float:1} of {capacity:float:1}")
    );
    assert_eq!(
        items_ui::money_template(&profile, &strings, "de").text,
        "Purse {money:int:grouped}"
    );

    let empty = catalog(&[]);
    assert_eq!(
        items_ui::money_template(&profile, &empty, "en").text,
        "[items.purse]"
    );
}

/// A context with numbers, booleans and lists of every kind ISV-081 compares.
struct Mixed;

impl Context for Mixed {
    fn value(&self, key: &str) -> Option<Value<'_>> {
        Some(match key {
            "count" => Value::Int(5),
            "neg" => Value::Int(-5),
            "speed" => Value::Float(2.0),
            "huge" => Value::Float(-1e39),
            "edge" => Value::Float(-(2f64.powi(127))),
            "off" => Value::Bool(false),
            "on" => Value::Bool(true),
            "short" => Value::List(vec![Value::Int(1)]),
            "long" => Value::List(vec![Value::Int(2)]),
            "flags" => Value::List(vec![Value::Name("no_trade")]),
            "worn" => Value::Bool(true),
            _ => return None,
        })
    }
}

fn mixed_fields(key: &str) -> Option<FieldKind> {
    Some(match key {
        "worn" => FieldKind::Bool,
        "flags" => FieldKind::Flags,
        "count" | "neg" | "speed" | "huge" | "edge" | "off" | "on" | "short" | "long" => FieldKind::Value,
        _ => return None,
    })
}

fn mixed(text: &str) -> bool {
    Condition::parse(text, mixed_fields).unwrap().evaluate(&Mixed)
}

#[test]
fn isv_081_flag_tests_need_the_named_flag_and_a_valid_name() {
    assert!(mixed("flags has no_trade"));
    assert!(!mixed("flags has no_service"));
    assert!(!mixed("flags has _hidden"));
    for invalid in ["flags has 9a", "flags has -a"] {
        assert!(Condition::parse(invalid, mixed_fields).is_err(), "{invalid}");
    }
}

#[test]
fn isv_081_comparisons_must_fit_the_field_type() {
    for valid in [
        "count overlaps 3",
        "count overlaps speed",
        "flags = [no_trade]",
        "off = true",
    ] {
        assert!(Condition::parse(valid, mixed_fields).is_ok(), "{valid}");
    }
    for invalid in [
        "worn < 1",
        "count < true",
        "count >= [1]",
        "worn overlaps 3",
        "count overlaps -1",
        "worn = [true]",
        "flags = no_trade",
    ] {
        assert!(Condition::parse(invalid, mixed_fields).is_err(), "{invalid}");
    }
    assert!(mixed("count overlaps 3"));
    assert!(!mixed("count overlaps 2"));
}

#[test]
fn isv_081_integers_and_floats_compare_by_exact_value() {
    for (text, expected) in [
        ("speed > 1.5", true),
        ("speed < 1.5", false),
        ("speed > 1", true),
        ("speed < 3", true),
        ("speed = 2", true),
        ("count < 5.5", true),
        ("count > 4.5", true),
        ("count = 5.0", true),
        ("count < 5.0", false),
        ("count > 5.5", false),
        ("neg > -5.5", true),
        ("neg < -4.5", true),
        ("neg = -5.0", true),
        ("neg > -5.0", false),
        ("count < 1e39", true),
        ("huge < -170141183460469231731687303715884105728", true),
        ("edge = -170141183460469231731687303715884105728", true),
        ("edge < -170141183460469231731687303715884105727", true),
    ] {
        assert_eq!(mixed(text), expected, "{text}");
    }
}

#[test]
fn isv_081_booleans_and_lists_only_test_equality() {
    for (text, expected) in [
        ("off != on", true),
        ("off = on", false),
        ("off = false", true),
        ("off < on", false),
        ("on > off", false),
        ("short != long", true),
        ("short = long", false),
        ("short < long", false),
        ("long > short", false),
        ("count != 4", true),
        ("count != 5", false),
    ] {
        assert_eq!(mixed(text), expected, "{text}");
    }
}

// IWN-063A (Q-2413): `iwn.shop.basket` has no default; when set it loads the cells in order and each mode's controls,
// and it refuses an empty or oversized cell list, a repeated cell and a path with an empty part.
#[test]
fn iwn_063a_q2413_shop_basket_loads_typed_controls_and_rejects_bad_paths() {
    use items_ui::{BasketMode, ShopBasket};
    assert_eq!(ShopBasket::from_profile(&load(&source("")).unwrap()), None);
    let basket = |cells: &str, tab: &str| {
        format!(
            "[iwn.shop.basket]\ncells = {cells}\n\
             buy = {{ group = 'base_buy', tab = '{tab}', commit = 'btn_buy', total = 'text_total', clear = 'btn_clear' }}\n\
             sell = {{ group = 'base_sell', tab = 'base_buy/btn_to_sell', commit = 'btn_sell', total = 'text_total', label = 'text_label', info = 'text_info' }}\n"
        )
    };
    let profile = load(&source(&basket("['cell_a', 'cell_b']", "base_sell/btn_to_buy"))).unwrap();
    assert_eq!(
        ShopBasket::from_profile(&profile),
        Some(ShopBasket {
            cells: vec!["cell_a".into(), "cell_b".into()],
            counts: None,
            buy: BasketMode {
                group: "base_buy".into(),
                tab: "base_sell/btn_to_buy".into(),
                commit: "btn_buy".into(),
                total: "text_total".into(),
                clear: Some("btn_clear".into()),
                label: None,
                info: None,
            },
            sell: BasketMode {
                group: "base_sell".into(),
                tab: "base_buy/btn_to_sell".into(),
                commit: "btn_sell".into(),
                total: "text_total".into(),
                clear: None,
                label: Some("text_label".into()),
                info: Some("text_info".into()),
            },
        })
    );
    let too_many = format!(
        "[{}]",
        (0..29)
            .map(|index| format!("'cell_{index}'"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    for (cells, tab) in [
        ("[]", "btn_to_buy"),
        (too_many.as_str(), "btn_to_buy"),
        ("['cell_a', 'CELL_A']", "btn_to_buy"),
        ("['cell_a', 'group//cell_b']", "btn_to_buy"),
        ("['cell_a']", "base_sell//btn_to_buy"),
    ] {
        let error = load(&source(&basket(cells, tab))).unwrap_err().to_string();
        assert!(error.contains("iwn.shop.basket"), "{cells} {tab}: {error}");
    }
}

// IWN-063A (Q-2583): `iwn.shop.basket.counts` is optional, none by default; when given it loads the text paths in
// order, and it refuses a list longer or shorter than `cells`, a repeated text and a path with an empty part.
#[test]
fn iwn_063a_q2583_shop_basket_counts_load_and_match_the_cells() {
    use items_ui::ShopBasket;
    let basket = |counts: &str| {
        format!(
            "[iwn.shop.basket]\ncells = ['cell_a', 'cell_b']\n{counts}\n\
             buy = {{ group = 'base_buy', tab = 'btn_to_buy', commit = 'btn_buy', total = 'text_total' }}\n\
             sell = {{ group = 'base_sell', tab = 'btn_to_sell', commit = 'btn_sell', total = 'text_total' }}\n"
        )
    };
    let counts = |line: &str| {
        ShopBasket::from_profile(&load(&source(&basket(line))).unwrap()).map(|basket| basket.counts)
    };
    assert_eq!(counts(""), Some(None), "none by default");
    assert_eq!(
        counts("counts = ['count_a', 'group/count_b']"),
        Some(Some(vec!["count_a".into(), "group/count_b".into()]))
    );
    for bad in [
        "counts = ['count_a']",
        "counts = ['count_a', 'count_b', 'count_c']",
        "counts = []",
        "counts = ['count_a', 'COUNT_A']",
        "counts = ['count_a', 'group//count_b']",
    ] {
        let error = load(&source(&basket(bad))).unwrap_err().to_string();
        assert!(error.contains("iwn.shop.basket"), "{bad}: {error}");
    }
}

// IWN-070A (Q-2499): `iwn.found.frames` (up to 32 images, default []), `.frame_time` (seconds above 0, default 0.1),
// `.uv` (four fractions, default [0, 0, 1, 1]) and `.tint` (u32, default 0x46FFFF80) in `profile/ui/items.toml`.
#[test]
fn iwn_070a_q2499_found_keys_default_and_bound() {
    let defaults = load(&source("")).unwrap();
    assert_eq!(defaults.list("iwn.found.frames").map(<[_]>::len), Some(0));
    assert_eq!(defaults.float("iwn.found.frame_time"), Some(0.1));
    assert_eq!(
        defaults.get("iwn.found.uv"),
        Some(&vec![0.0, 0.0, 1.0, 1.0].into())
    );
    assert_eq!(defaults.int("iwn.found.tint"), Some(0x46FF_FF80));
    let frames = |count: usize| {
        (0..count)
            .map(|frame| format!("'icons/found_{frame}.ktx2'"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let loaded = load(&source(&format!(
        "[iwn.found]\nframes = [{}]\nframe_time = 0.25\nuv = [0.140625, 0.140625, 0.84375, 0.84375]\ntint = 0x11223344",
        frames(32)
    )))
    .unwrap();
    assert_eq!(loaded.list("iwn.found.frames").map(<[_]>::len), Some(32));
    assert_eq!(loaded.float("iwn.found.frame_time"), Some(0.25));
    assert_eq!(
        loaded.get("iwn.found.uv"),
        Some(&vec![0.140625, 0.140625, 0.84375, 0.84375].into())
    );
    assert_eq!(loaded.int("iwn.found.tint"), Some(0x1122_3344));
    for (key, value) in [
        ("frames", format!("[{}]", frames(33))),
        ("frames", "[7]".to_owned()),
        ("frame_time", "0".into()),
        ("uv", "[0, 0, 1]".into()),
        ("uv", "[0, 0, 1, 1.5]".into()),
        ("tint", "4294967296".into()),
    ] {
        let error = load(&source(&format!("[iwn.found]\n{key} = {value}"))).unwrap_err();
        assert!(
            error.problems.iter().any(|problem| problem.file == items_ui::FILE
                && problem
                    .key
                    .as_deref()
                    .is_some_and(|found| found.starts_with(&format!("iwn.found.{key}")))),
            "{key} = {value}: {error}"
        );
    }
}

// IWN-070A (Q-2499): `storage` binds `edit_search` (an entry) and `btn_search` (a button) as optional controls.
#[test]
fn iwn_070a_q2499_storage_search_controls_are_optional() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let layout = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
        [[root.children]]
        id = "edit_search"
        kind = "entry"
        font = { role = "default", size = 12 }
        rect = [0, 0, 50, 20]
        [[root.children]]
        id = "btn_search"
        kind = "button"
        rect = [50, 0, 70, 20]
    "#,
    )
    .unwrap();
    let profile = load(&source("")).unwrap();
    let bindings = Layouts::new(&profile, |_| None).resolve("storage", &layout.root);
    assert_eq!(bindings.controls["edit_search"], [vec![0]]);
    assert_eq!(bindings.controls["btn_search"], [vec![1]]);
    for search in ["edit_search", "btn_search"] {
        assert!(!bindings.missing.contains(search), "{search}");
    }
    assert!(bindings.missing.contains("btn_close"), "{:?}", bindings.missing);
    let bare = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
    "#,
    )
    .unwrap();
    let bindings = Layouts::new(&profile, |_| None).resolve("storage", &bare.root);
    for search in ["edit_search", "btn_search"] {
        assert!(!bindings.controls.contains_key(search), "{search}");
        assert!(!bindings.missing.contains(search), "{search} is optional");
    }
}

// IWN-021A (Q-2538): `iwn.inventory.search_text` and `.search_title` in `profile/ui/items.toml` are optional string
// IDs, unset (empty) by default.
#[test]
fn iwn_021a_q2538_inventory_search_texts_are_optional_string_ids() {
    let defaults = load(&source("")).unwrap();
    for key in ["iwn.inventory.search_text", "iwn.inventory.search_title"] {
        assert_eq!(defaults.get(key), Some(&cs_profile::ProfileValue::Unset), "{key}");
    }
    let loaded = load(&source(
        "[iwn.inventory]\nsearch_text = 'fixture.search.text'\nsearch_title = 'fixture.search.title'",
    ))
    .unwrap();
    assert_eq!(
        loaded.str("iwn.inventory.search_text"),
        Some("fixture.search.text")
    );
    assert_eq!(
        loaded.str("iwn.inventory.search_title"),
        Some("fixture.search.title")
    );
    let empty = load(&source("[iwn.inventory]\nsearch_text = ''\nsearch_title = ''")).unwrap();
    assert_eq!(empty.str("iwn.inventory.search_text"), None);
    for (key, value) in [
        ("search_text", "7"),
        ("search_title", "['fixture.search.title']"),
        ("search_text", "'Not An Id'"),
    ] {
        let error = load(&source(&format!("[iwn.inventory]\n{key} = {value}"))).unwrap_err();
        assert!(
            error.problems.iter().any(|problem| problem.file == items_ui::FILE
                && problem
                    .key
                    .as_deref()
                    .is_some_and(|found| found.starts_with(&format!("iwn.inventory.{key}")))),
            "{key} = {value}: {error}"
        );
    }
}

// IWN-021A (Q-2538): `inventory` binds `btn_search` (a button) as an optional control; a layout without it misses
// nothing for it.
#[test]
fn iwn_021a_q2538_inventory_search_button_is_optional() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let layout = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
        [[root.children]]
        id = "btn_search"
        kind = "button"
        rect = [50, 0, 70, 20]
    "#,
    )
    .unwrap();
    let profile = load(&source("")).unwrap();
    let layouts = Layouts::new(&profile, |_| None);
    let bindings = layouts.resolve("inventory", &layout.root);
    assert_eq!(bindings.controls["btn_search"], [vec![0]]);
    assert!(!bindings.missing.contains("btn_search"));
    assert!(bindings.missing.contains("btn_close"), "{:?}", bindings.missing);
    let bare = layout::read(
        br#"
        format = 1
        design_size = [100, 100]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 100, 100]
    "#,
    )
    .unwrap();
    let bindings = layouts.resolve("inventory", &bare.root);
    assert!(!bindings.controls.contains_key("btn_search"));
    assert!(!bindings.missing.contains("btn_search"), "btn_search is optional");
}

const SECTIONED_ROWS: &str = r#"
[tooltip]
lines = [
    { text = "{name}", to = "name", colours = [{ when = "compare_with", colour = 1 }] },
    { text = "{durability}", to = "durability" },
    { extras = true, section = 2 },
    { when = "compare_with", text = "{name}", section = 6, align = "right", wrap = true },
]
"#;

fn sectioned(rows: &str, sections: &str) -> MemorySource {
    source(&format!("{rows}\n[tooltip.sections]\n{sections}\n"))
}

// IWN-058 and IWN-058A (Q-2596): `tooltip.sections` loads its header, lines, bars, `bar_after`, width, extras, backs,
// `bottom` (default 3) and `compare` (`key` default `ctrl`); the rows take `to`, `section`, `wrap` and `align =
// "right"`, and `compare_with` is a tooltip condition.
#[test]
fn iwn_058_q2596_sectioned_tooltip_loads_header_sections_and_row_fields() {
    use items_ui::{Align, HeaderField, TooltipCompare, TooltipHeader, TooltipSections, TooltipWidth};
    let profile = load(&sectioned(
        SECTIONED_ROWS,
        r#"
header = { heading = "str_heading", name = "base_main/str_name", durability_bar = "base_main/pro_durability", icon = "base_main/img_icon" }
lines = ["base_str/string_0", "base_str/string_1"]
bars = ["img_bar_2", "img_bar_3"]
bar_after = [1, 6]
width = { narrow = 290, wide = 400, chars = 40 }
root_extra = 20
back_extra = 10
backs = ["img_back_2", "img_back"]
compare = { heading = "items.tooltip.compare" }
"#,
    ))
    .unwrap();
    assert_eq!(
        TooltipSections::from_profile(&profile),
        Some(TooltipSections {
            header: TooltipHeader {
                heading: Some("str_heading".into()),
                name: Some("base_main/str_name".into()),
                durability_bar: Some("base_main/pro_durability".into()),
                icon: Some("base_main/img_icon".into()),
                ..TooltipHeader::default()
            },
            lines: vec!["base_str/string_0".into(), "base_str/string_1".into()],
            bars: vec!["img_bar_2".into(), "img_bar_3".into()],
            bar_after: vec![1, 6],
            width: TooltipWidth {
                narrow: 290,
                wide: 400,
                chars: 40,
            },
            root_extra: 20,
            back_extra: 10,
            backs: vec!["img_back_2".into(), "img_back".into()],
            bottom: 3,
            compare: Some(TooltipCompare {
                key: "ctrl".into(),
                heading: "items.tooltip.compare".into(),
            }),
        })
    );
    let rows = Rows::from_profile(&profile).tooltip_lines;
    assert_eq!(
        rows.iter()
            .map(|row| (row.to, row.section, row.wrap))
            .collect::<Vec<_>>(),
        [
            (Some(HeaderField::Name), None, false),
            (Some(HeaderField::Durability), None, false),
            (None, Some(2), false),
            (None, Some(6), true),
        ]
    );
    assert!(rows[2].extras);
    assert_eq!(rows[3].align, Align::Right);
    assert!(profile.item_conditions().get("compare_with").is_some());

    let bare = load(&sectioned(
        "[tooltip]\nlines = [{ text = '{name}', section = 1 }]",
        "lines = ['string_0']\nwidth = { narrow = 1, wide = 2, chars = 3 }\nbottom = -2",
    ))
    .unwrap();
    let bare = TooltipSections::from_profile(&bare).unwrap();
    assert_eq!(bare.header, TooltipHeader::default());
    assert!(bare.bars.is_empty() && bare.bar_after.is_empty() && bare.backs.is_empty());
    assert_eq!((bare.root_extra, bare.back_extra, bare.bottom), (0, 0, -2));
    assert_eq!(bare.compare, None);
    for key in ["Ctrl", "ControlLeft", "KeyQ", "shift"] {
        let compare = format!("compare = {{ key = '{key}', heading = 'items.tooltip.compare' }}");
        let profile = load(&sectioned(
            SECTIONED_ROWS,
            &format!("lines = ['string_0']\nwidth = {{ narrow = 1, wide = 2, chars = 3 }}\n{compare}"),
        ))
        .unwrap_or_else(|error| panic!("{key}: {error}"));
        let sections = TooltipSections::from_profile(&profile).unwrap();
        assert_eq!(sections.compare.unwrap().key, key);
    }
}

// IWN-058 and IWN-058A (Q-2596): a bad `to`, a section out of 1 to 8 or missing on a row without `to` (an `extras`
// row too) while `tooltip.sections` is set, more than 40 line controls, a bad key name, a `bar_after` entry out of 1
// to 8 and a bad or repeated path are refused, each naming its key.
#[test]
fn iwn_058_q2596_sectioned_tooltip_refusals_name_their_keys() {
    const SECTIONS: &str =
        "lines = ['string_0', 'string_1']\nwidth = { narrow = 290, wide = 400, chars = 40 }";
    let row = |row: &str| format!("[tooltip]\nlines = [{{ text = '{{name}}', to = 'name' }}, {row}]");
    assert!(load(&sectioned(&row("{ text = 'x', section = 8 }"), SECTIONS)).is_ok());
    let too_many = format!(
        "lines = [{}]\nwidth = {{ narrow = 1, wide = 2, chars = 3 }}",
        (0..41)
            .map(|index| format!("'string_{index}'"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let forty = too_many.replace(", 'string_40'", "");
    assert!(load(&sectioned(SECTIONED_ROWS, &forty)).is_ok());
    let cases = [
        (
            row("{ text = 'x', to = 'price' }"),
            SECTIONS.to_owned(),
            "tooltip.lines",
            "\"price\"",
        ),
        (
            row("{ text = 'x', section = 0 }"),
            SECTIONS.into(),
            "tooltip.lines",
            "0 is out of range",
        ),
        (
            row("{ text = 'x', section = 9 }"),
            SECTIONS.into(),
            "tooltip.lines",
            "9 is out of range",
        ),
        (
            row("{ text = 'x' }"),
            SECTIONS.into(),
            "tooltip.lines[1].section",
            "needs a section",
        ),
        (
            row("{ extras = true }"),
            SECTIONS.into(),
            "tooltip.lines[1].section",
            "needs a section",
        ),
        (SECTIONED_ROWS.into(), too_many, "tooltip.sections", "41 items"),
        (
            SECTIONED_ROWS.into(),
            format!("{SECTIONS}\ncompare = {{ key = 'KeyCtrl', heading = 'items.tooltip.compare' }}"),
            "tooltip.sections.compare.key",
            "unknown key name",
        ),
        (
            SECTIONED_ROWS.into(),
            format!("{SECTIONS}\nbar_after = [1, 0]"),
            "tooltip.sections",
            "0 is out of range",
        ),
        (
            SECTIONED_ROWS.into(),
            format!("{SECTIONS}\nbar_after = [9]"),
            "tooltip.sections",
            "9 is out of range",
        ),
        (
            SECTIONED_ROWS.into(),
            SECTIONS.replace("'string_1'", "'STRING_0'"),
            "tooltip.sections.lines[1]",
            "repeated control path",
        ),
        (
            SECTIONED_ROWS.into(),
            format!("{SECTIONS}\nheader = {{ icon = 'base//img_icon' }}"),
            "tooltip.sections.header.icon",
            "invalid control path",
        ),
    ];
    for (rows, sections, key, message) in cases {
        let error = load(&sectioned(&rows, &sections)).unwrap_err().to_string();
        assert!(
            error.contains(key) && error.contains(message),
            "{key}, {message}: {error}"
        );
    }
}

// IWN-058 (Q-2596): without `tooltip.sections` nothing changes: no sections, the default rows have no `to`, section or
// wrap, and today's rows load without a section.
#[test]
fn iwn_058_q2596_profiles_without_sections_are_unchanged() {
    use items_ui::TooltipSections;
    let defaults = load(&source("")).unwrap();
    assert_eq!(TooltipSections::from_profile(&defaults), None);
    let rows = Rows::from_profile(&defaults).tooltip_lines;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.to.is_none() && row.section.is_none() && !row.wrap)
    );
    let today = load(&source(
        "[tooltip]\nlines = [{ text = '{name}', style = 'title' }, { extras = true }, { text = '{description}', align = 'left' }]",
    ))
    .unwrap();
    assert_eq!(TooltipSections::from_profile(&today), None);
    assert_eq!(Rows::from_profile(&today).tooltip_lines.len(), 3);
}

// IWN-058 (Q-2596): with `tooltip.sections`, `item_info` binds the header texts, the durability bar (a progress
// control), the icon, lines, bars and backs as paths from the root, all required and of their kinds; `mins` becomes
// optional and the plain `string_<n>` lines are not looked up. Without it the window binds as before.
#[test]
fn iwn_058_q2596_item_info_binds_section_controls_by_kind() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let layout = layout::read(
        br#"
        format = 1
        design_size = [400, 400]
        [root]
        id = "root"
        kind = "window"
        rect = [0, 0, 400, 400]
        [[root.children]]
        id = "str_heading"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 0, 100, 20]
        [[root.children]]
        id = "base_main"
        kind = "window"
        rect = [0, 20, 400, 80]
        [[root.children.children]]
        id = "str_name"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 0, 100, 20]
        [[root.children.children]]
        id = "pro_durability"
        kind = "progress"
        rect = [0, 20, 100, 30]
        [[root.children.children]]
        id = "img_icon"
        kind = "image"
        rect = [0, 30, 32, 62]
        [[root.children]]
        id = "base_str"
        kind = "window"
        rect = [0, 80, 400, 400]
        [[root.children.children]]
        id = "string_0"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 0, 100, 20]
        [[root.children]]
        id = "img_bar_2"
        kind = "image"
        rect = [0, 100, 400, 103]
        [[root.children]]
        id = "str_bar"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 110, 100, 120]
        [[root.children]]
        id = "img_back"
        kind = "image"
        rect = [0, 0, 400, 400]
        [[root.children]]
        id = "string_5"
        kind = "text"
        font = { role = "default", size = 12 }
        rect = [0, 120, 100, 140]
    "#,
    )
    .unwrap();
    let profile = load(&sectioned(
        SECTIONED_ROWS,
        r#"
header = { heading = "str_heading", name = "base_main/str_name", kind = "base_main/str_kind", durability_bar = "base_main/pro_durability", icon = "base_main/img_icon" }
lines = ["base_str/string_0", "base_str/string_1"]
bars = ["img_bar_2", "str_bar"]
backs = ["img_back"]
width = { narrow = 290, wide = 400, chars = 40 }
"#,
    ))
    .unwrap();
    let bindings = Layouts::new(&profile, |_| None).resolve("item_info", &layout.root);
    for (path, node) in [
        ("str_heading", vec![0]),
        ("base_main/str_name", vec![1, 0]),
        ("base_main/pro_durability", vec![1, 1]),
        ("base_main/img_icon", vec![1, 2]),
        ("base_str/string_0", vec![2, 0]),
        ("img_bar_2", vec![3]),
        ("img_back", vec![5]),
    ] {
        assert_eq!(bindings.controls.get(path), Some(&vec![node]), "{path}");
        assert!(!bindings.missing.contains(path), "{path}");
    }
    // Absent, or of another kind than a bar's image: missing.
    for path in ["base_main/str_kind", "base_str/string_1", "str_bar"] {
        assert!(bindings.missing.contains(path), "{path}: {:?}", bindings.missing);
    }
    assert!(!bindings.missing.contains("mins"), "{:?}", bindings.missing);
    assert!(!bindings.controls.contains_key("string_5"));

    let plain = load(&source("")).unwrap();
    let bindings = Layouts::new(&plain, |_| None).resolve("item_info", &layout.root);
    assert!(bindings.missing.contains("mins"), "{:?}", bindings.missing);
    assert_eq!(bindings.controls.get("string_5"), Some(&vec![vec![6]]));
    assert!(
        bindings.controls.keys().all(|path| !path.contains('/')),
        "{:?}",
        bindings.controls.keys()
    );
}

// IWN-083A (Q-2597): `iwn.trade.log = { list, text }` is none by default; set, it loads the list's path and the line's
// string key, and a bad path or a text that is no string key is refused.
#[test]
fn iwn_083a_q2597_trade_log_loads_and_refuses_a_bad_path() {
    use items_ui::TradeLog;
    assert_eq!(TradeLog::from_profile(&load(&source("")).unwrap()), None);
    let log = |list: &str, text: &str| {
        source(&format!(
            "[iwn.trade]\nlog = {{ list = '{list}', text = '{text}' }}"
        ))
    };
    let profile = load(&log("base_log/list_iteminfo", "items.trade.registered")).unwrap();
    assert_eq!(
        TradeLog::from_profile(&profile),
        Some(TradeLog {
            list: "base_log/list_iteminfo".into(),
            text: "items.trade.registered".into(),
        })
    );
    for (list, text, key) in [
        (
            "base_log//list_iteminfo",
            "items.trade.registered",
            "iwn.trade.log.list",
        ),
        ("", "items.trade.registered", "iwn.trade.log.list"),
        ("list_iteminfo", "Not a key!", "iwn.trade.log"),
    ] {
        let error = load(&log(list, text)).unwrap_err().to_string();
        assert!(error.contains(key), "{list:?} {text:?}: {error}");
    }
}

// IWN-083A (Q-2597): with `iwn.trade.log` the `trade` window binds its list as a required list control; without it the
// list is not looked up.
#[test]
fn iwn_083a_q2597_trade_binds_the_log_list_as_a_required_list() {
    use cs_formats::layout;
    use cs_profile::engine::items_ui::layouts::Layouts;

    let layout = |kind: &str| {
        let font = if kind == "image" {
            ""
        } else {
            "font = { role = \"default\", size = 12 }"
        };
        layout::read(
            format!(
                "format = 1\ndesign_size = [100, 100]\n[root]\nid = \"root\"\nkind = \"window\"\nrect = [0, 0, 100, 100]\n\
                 [[root.children]]\nid = \"list_iteminfo\"\nkind = \"{kind}\"\n{font}\nrect = [0, 0, 100, 50]\n"
            )
            .as_bytes(),
        )
        .unwrap()
    };
    let profile = load(&source(
        "[iwn.trade]\nlog = { list = 'list_iteminfo', text = 'items.trade.registered' }",
    ))
    .unwrap();
    let layouts = Layouts::new(&profile, |_| None);
    let bindings = layouts.resolve("trade", &layout("list").root);
    assert_eq!(bindings.controls.get("list_iteminfo"), Some(&vec![vec![0]]));
    assert!(!bindings.missing.contains("list_iteminfo"));
    for other in ["text", "image"] {
        let bindings = layouts.resolve("trade", &layout(other).root);
        assert!(
            bindings.missing.contains("list_iteminfo"),
            "{other}: {:?}",
            bindings.missing
        );
    }
    let plain = load(&source("")).unwrap();
    let bindings = Layouts::new(&plain, |_| None).resolve("trade", &layout("list").root);
    assert!(!bindings.controls.contains_key("list_iteminfo"));
    assert!(!bindings.missing.contains("list_iteminfo"));
}
