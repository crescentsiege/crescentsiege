// T-LAY-04 compile check for the UI pass module and its draw list dependency.
#[test]
fn t_lay_04_ui_pass_module_compiles() {
    #[allow(unused_imports)]
    use cs_render::ui;

    assert!(cs_ui::draw::UiDrawList::default().quads.is_empty());
}
