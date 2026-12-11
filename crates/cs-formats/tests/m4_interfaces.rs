use cs_formats::{
    font, layout,
    strings::{StringId, StringTable},
};

// T-LAY-01 and T-STR-01 compile check for the shared format models.
#[test]
fn t_lay_01_and_t_str_01_format_modules_compile() {
    let id = StringId("ui.test.label".into());
    let table = StringTable {
        language: "en".into(),
        namespace: "ui".into(),
        entries: [(id.clone(), "Test".into())].into(),
        args: Default::default(),
    };
    let root = layout::LayoutNode {
        kind: layout::NodeKind::Static,
        id: "label".into(),
        rect: [0, 0, 100, 20],
        drag: None,
        role: 0,
        tooltip: Some(layout::TextValue::Id(id.clone())),
        sounds: layout::NodeSounds::default(),
        resident: layout::Residency::default(),
        hidden: false,
        children: Vec::new(),
    };
    let layout = layout::Layout {
        format: layout::FORMAT_VERSION,
        design_size: [1024, 768],
        root,
    };
    assert_eq!(layout.root.tooltip, Some(layout::TextValue::Id(id.clone())));
    assert_eq!(table.entries.get(&id).map(String::as_str), Some("Test"));
    assert_eq!(font::FORMAT_VERSION, 1);
}
