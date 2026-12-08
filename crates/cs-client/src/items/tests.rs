#![allow(clippy::unwrap_used)]

use cs_formats::layout::{self, Layout, registry};
use cs_profile::{
    MANIFEST_ID, MemorySource, Profile,
    engine::{engine_tables, items_ui, profile_schema},
};
use cs_ui::{placement::UiScale, windows::WindowManager};

use super::{Layouts, Windows};

fn layout(children: &str) -> Layout {
    layout::read(
        format!("format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,100,100]\n{children}")
            .as_bytes(),
    )
    .unwrap()
}

fn node(id: &str, attrs: &str, path: &str) -> String {
    format!("[[{path}]]\nid='{id}'\nrect=[0,0,20,20]\n{attrs}\n")
}

fn mapped_control(id: &str, window: &str, path: &str) -> String {
    match window {
        "inventory" | "status" | "shop" | "trade" | "loot" => node(id, "kind='button'", path),
        "count_dialog" => node(id, "kind='entry'\nfont={role='default',size=10}", path),
        "item_service" => area_node(id, path),
        "durability" => node(id, "kind='image'", path),
        _ => text_node(id, path),
    }
}

fn area_node(id: &str, path: &str) -> String {
    node(id, "kind='area'\narea_kind='test_cells'", path)
}

fn text_node(id: &str, path: &str) -> String {
    node(id, "kind='text'\nfont={role='default',size=10}", path)
}

// T-IWN-01: every window participates in registration and diagnostics. The synthetic
// layout uses separate ID maps, an ordered group search and duplicate IDs.
#[test]
fn t_iwn_01_item_bindings_and_missing_controls() {
    const CONTROLS: &[(&str, &str)] = &[
        ("inventory", "btn_gold"),
        ("status", "tab_test"),
        ("status_page", "stat_test"),
        ("item_info", "string_39"),
        ("repair_tip", "string_repairgold"),
        ("count_dialog", "edit_trade"),
        ("npc_menu", "Text_Title"),
        ("shop", "btn_page_down"),
        ("storage", "string_wareitem_name"),
        ("trade", "btn_trade_other"),
        ("item_service", "target_test"),
        ("loot", "btn_take_all"),
        ("hotkeys", "slot_test"),
        ("durability", "warning_test"),
    ];
    let mut ui_values = r#"
[iwn]
area_kinds = [
    {kind='test_cells',role='inv',area='worn',window='inventory',cells=[3],slots={'3'=12},count_offset=10},
    {kind=42,role='inv',area='bag',window='inventory',cells=[4],offset=5,count_offset=10},
]
[iwn.status]
tabs = [{control='tab_test',window='status_page'}]
lines = [{control='stat_test',text='items.cannot_equip'}]
[iwn.durability]
parts = [{control='warning_test',slots=[0],when='true'}]
[iwn.services.test]
cells = [{role=0,controls=['target_test']}]
[hotkeys.window]
layouts = [{slots=['slot_test'], icons=[], names=['slot_test'], counts=[], page='page_test', group='hotkeys_group'}]
"#.to_owned();
    let mut registry_text = String::new();
    for (window, control) in CONTROLS {
        registry_text += &format!("[{window}]\nlayout='ui/{window}.layout'\n");
        if *window == "loot" {
            registry_text += "place = { by_width = [{ min_width = 0, layout = 'ui/loot.layout' }, { min_width = 1400, layout = 'ui/loot_wide.layout' }] }\n";
        }
        ui_values += &format!(
            "\n[iwn.windows.{window}]\nids={{'{control}'='mapped_id', group='panel'}}\nsearch=['group','root']\n"
        );
    }
    let source = MemorySource::new()
        .with(MANIFEST_ID, "name='layout-test'\nversion='1.0.0'\nprofile_api='1.4'")
        .with(items_ui::FILE, ui_values)
        .with("strings/en/items.toml", "items.cannot_equip='Cannot equip'\nitems.destroy_confirm='Destroy?'\n[items.count]\nquantity='Quantity'");
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    let registry = registry::read(registry_text.as_bytes()).unwrap();
    let mut ui = WindowManager::new(registry.clone(), [1024, 768], UiScale::resolve(None, 1.0)).unwrap();
    for (window, _) in CONTROLS {
        let mut children = mapped_control("mapped_id", window, "root.children");
        children += &node("panel", "kind='window'", "root.children");
        let path = "root.children.children";
        match *window {
            "inventory" => {
                children += &node("mapped_id", "kind='static'", path);
                children += &mapped_control("MAPPED_ID", window, path);
                children += &area_node("item_3", path);
                children += &node("item_4", "kind='area'\narea_kind=42", path);
                children += &text_node("quantity_13", path);
            }
            "hotkeys" => {
                children += &node("hotkeys_group", "kind='window'", path);
                let local = "root.children.children.children";
                children += &area_node("mapped_id", local);
                children += &text_node("mapped_id", local);
                children += &text_node("page_test", local);
            }
            _ => children += &mapped_control("mapped_id", window, path),
        }
        ui.insert_layout(format!("ui/{window}.layout"), layout(&children));
    }
    ui.insert_layout("ui/loot_wide.layout".into(), layout(""));
    let layouts = Layouts::new(&profile, |_| None);
    let mut windows = Windows::default();
    assert_eq!(
        windows.register(&mut ui, layouts, 1, &registry).len(),
        CONTROLS.len()
    );

    for (window, control) in CONTROLS {
        let id = windows.id(window).unwrap();
        let instance = ui.window(id).unwrap();
        assert!(!instance.visible(), "{window} must start inert");
        let paths = windows.bindings(window).unwrap().controls.get(*control).unwrap();
        let path = paths.first().unwrap();
        assert_eq!(
            path.first(),
            Some(&1),
            "ordered search must choose panel over root for {window}"
        );
        let node = windows.node(&ui, window, path).unwrap();
        assert!(
            instance
                .tree
                .node(node)
                .unwrap()
                .control_id
                .eq_ignore_ascii_case("mapped_id")
        );
        if *window == "hotkeys" {
            assert_eq!(paths.len(), 2, "area and text can share a hotkey control ID");
        }
        if *window == "inventory" {
            assert_eq!(instance.tree.node(node).unwrap().control_id, "MAPPED_ID");
        }
    }

    let inventory = windows.bindings("inventory").unwrap();
    assert!(
        inventory
            .cells
            .iter()
            .any(|cell| cell.area == "worn" && cell.index == 12 && cell.count.is_some())
    );
    assert!(
        inventory
            .cells
            .iter()
            .any(|cell| cell.area == "bag" && cell.index == 9 && cell.count.is_none())
    );
    assert!(windows.missing().any(|problem| problem == ("inventory", "14")));
    assert!(
        windows
            .missing()
            .any(|problem| problem == ("count_dialog", "btn_ok"))
    );

    ui.resize([1600, 900], UiScale::resolve(None, 1.0));
    windows.rebind(&ui);
    assert!(
        windows
            .missing()
            .any(|problem| problem == ("loot", "btn_take_all"))
    );
    assert!(
        !windows
            .bindings("loot")
            .unwrap()
            .controls
            .contains_key("btn_take_all")
    );

    // A selected layout asset can itself be unavailable.
    let mut empty = WindowManager::new(registry.clone(), [1024, 768], UiScale::resolve(None, 1.0)).unwrap();
    windows.register(&mut empty, Layouts::new(&profile, |_| None), 1, &registry);
    assert!(windows.id("inventory").is_none());
    assert!(windows.missing().any(|problem| problem == ("inventory", "")));
}
