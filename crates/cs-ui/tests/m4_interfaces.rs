use cs_ui::{
    UiPlatform,
    draw::UiDrawList,
    input::{KeyboardEvent, TextEvent, UiInput},
    text::TextMetrics,
};

// T-UIS-04 compile check for the entry and its headless host interfaces.
#[test]
fn t_uis_04_ui_modules_compile() {
    #[allow(unused_imports)]
    use cs_ui::{
        clone,
        controls::{
            button, entry, image, list, progress, scrollbar, slider, static_area, text, tooltip, tree,
        },
        cursor, message_box, placement,
        text::{atlas, font, markup, measure, raster, shape},
        windows,
    };

    let _: Option<(&dyn UiPlatform, &dyn TextMetrics)> = None;
    let input = UiInput {
        keyboard: vec![KeyboardEvent::Text(TextEvent::CompositionStart)],
        ..UiInput::default()
    };
    assert_eq!(input.keyboard.len(), 1);
    assert!(UiDrawList::default().quads.is_empty());
}
