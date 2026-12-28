//! Sub task bar state and layout (HLP-020 to HLP-026).

use super::*;
use cs_profile::{ProfileValue, engine::hud::TaskbarButton};
use cs_ui::tree::UiTree;

const NAME: &str = "task_bar_sub";

#[derive(Debug, Default)]
pub(super) struct SubBar {
    buttons: Vec<TaskbarButton>,
    pending: Vec<(f64, usize)>,
    position: Option<[f32; 3]>,
}

impl FrontRuntime {
    #[cfg(feature = "dev")]
    pub(crate) fn smoke_subbar_controls(&self) -> Vec<(TaskbarButton, Option<cs_formats::layout::Rect>)> {
        let Some(window) = self.nqp_window(NAME).and_then(|id| self.ui.windows.window(id)) else {
            return Vec::new();
        };
        self.nqp
            .subbar
            .buttons
            .iter()
            .map(|button| {
                let rect = crate::m10::resolve_control_for_nation(
                    &self.content.profile,
                    &window.tree,
                    NAME,
                    &button.control,
                    self.nqp_nation(),
                )
                .filter(|&node| window.tree.is_visible(node))
                .and_then(|node| window.tree.node(node).map(|node| node.hit.unwrap_or(node.rect)));
                (button.clone(), rect)
            })
            .collect()
    }

    pub(super) fn helper_subbar(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let position = self.player.as_ref().map(|player| player.position);
        let moved = self.nqp.subbar.position.is_some() && self.nqp.subbar.position != position;
        self.nqp.subbar.position = position;
        if moved {
            self.helper_service_moved();
        }
        let Some(id) = self.nqp_window(NAME) else { return };
        if moved || escape == Some(id) {
            self.ui.windows.hide(id);
        }
        let player = self.hud_player();
        let nation = self.nqp_nation();
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let old_rect = window.rect();
        collapse(
            &self.content.profile,
            &mut window.tree,
            old_rect,
            player.helper_ready,
            nation,
        );
        if let Some(rect) = window
            .tree
            .root()
            .and_then(|root| window.tree.node(root))
            .map(|node| node.rect)
            && rect != old_rect
        {
            self.ui.windows.set_region(id, rect);
        }
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        for (index, button) in self.nqp.subbar.buttons.iter().enumerate() {
            let Some(node) = crate::m10::resolve_control_for_nation(
                &self.content.profile,
                &window.tree,
                NAME,
                &button.control,
                nation,
            )
            .filter(|id| {
                window
                    .tree
                    .node(*id)
                    .is_some_and(|node| matches!(node.control, ControlState::Button(_)))
            }) else {
                continue;
            };
            let shown = button.show_when.iter().all(|term| player.matches(term));
            window.tree.set_hidden(node, !shown);
            if window.accepts_input()
                && player.button_block(button).is_none()
                && frame.events.contains(&UiEvent::Click { node })
            {
                let deadline = self.time.now + f64::from(button.delay);
                let pending = &mut self.nqp.subbar.pending;
                let next = pending.partition_point(|&(time, _)| time <= deadline);
                pending.insert(next, (deadline, index));
            }
        }
        let state = &mut self.nqp.subbar;
        let end = state
            .pending
            .partition_point(|&(time, _)| time <= self.time.now + 0.000_001);
        let activated: Vec<_> = state
            .pending
            .drain(..end)
            .filter_map(|(_, index)| state.buttons.get(index).cloned())
            .collect();
        for button in activated {
            self.hud_button(button);
        }
    }
}

impl SubBar {
    pub(super) fn new(profile: &cs_profile::Profile) -> Self {
        Self {
            buttons: cs_profile::engine::ui_bindings::foundation::subbar_buttons(profile),
            ..Self::default()
        }
    }
}

fn collapse(profile: &cs_profile::Profile, tree: &mut UiTree, rect: [i32; 4], ready: bool, nation: u32) {
    use crate::m10::{field, profile_str};
    let Some(config) = profile.get("hlp.subbar.collapse") else {
        return;
    };
    let Some(root) = tree.root() else { return };
    let list = |key| match field(config, key) {
        Some(ProfileValue::List(values)) => values.as_slice(),
        _ => &[],
    };
    let resolve =
        |tree: &UiTree, path: &str| crate::m10::resolve_control_for_nation(profile, tree, NAME, path, nation);
    for path in list("hide").iter().filter_map(profile_str) {
        if let Some(node) = resolve(tree, path) {
            tree.set_hidden(node, !ready);
        }
    }
    let height = field(config, "measure")
        .and_then(profile_str)
        .and_then(|path| tree.layout_rect(resolve(tree, path)?))
        .map_or(0, |[_, t, _, b]| b.saturating_sub(t));
    let Some([_, t, _, b]) = tree.layout_rect(root) else {
        return;
    };
    let [left, top, right, bottom] = rect;
    let trim = b.saturating_sub(t).saturating_sub(bottom.saturating_sub(top));
    let wanted = if ready { 0 } else { height };
    let delta = wanted.saturating_sub(trim);
    if delta == 0 {
        return;
    }
    let shift: Vec<_> = list("shift")
        .iter()
        .filter_map(profile_str)
        .filter_map(|path| resolve(tree, path))
        .collect();
    for id in shift.iter().copied() {
        let mut parent = tree.node(id).and_then(|node| node.parent());
        let mut nested = false;
        while let Some(id) = parent {
            nested |= shift.contains(&id);
            parent = tree.node(id).and_then(|node| node.parent());
        }
        if !nested && id != root {
            translate_subtree(tree, id, [0, delta]);
        }
    }
    if let Some(node) = tree.node_mut(root) {
        node.rect = [left, top.saturating_add(delta), right, bottom];
    }
}

fn translate([l, t, r, b]: [i32; 4], [x, y]: [i32; 2]) -> [i32; 4] {
    [
        l.saturating_add(x),
        t.saturating_add(y),
        r.saturating_add(x),
        b.saturating_add(y),
    ]
}

pub(super) fn translate_subtree(tree: &mut UiTree, id: NodeId, delta: [i32; 2]) {
    let Some(node) = tree.node_mut(id) else { return };
    node.rect = translate(node.rect, delta);
    node.hit = node.hit.map(|rect| translate(rect, delta));
    node.drag = node.drag.map(|rect| translate(rect, delta));
    for child in node.children().to_vec() {
        translate_subtree(tree, child, delta);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_profile::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::placement::UiScale;

    fn helper_profile(helper: &str) -> Profile {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='subbar-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['helper_ui']",
            )
            .with("profile/ui/helper.toml", helper);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn player(helper_ready: bool, sitting: bool, nation: u8, zone: u16) -> crate::hud::Player {
        crate::hud::Player {
            zone,
            nation,
            gm_level: 0,
            gm: false,
            sitting,
            still: true,
            helper_ready,
            party: false,
            in_party: false,
            party_leader: false,
            recruiting: false,
            running: None,
            party_invite_shown: false,
            marks: Default::default(),
        }
    }

    #[test]
    fn hlp_020_show_when_terms_must_all_hold_and_off_zones_make_a_click_inert() {
        let profile = helper_profile(
            r#"
[hlp.subbar]
buttons=[
    {control='btn_locked',action='none',show_when='helper_locked'},
    {control='btn_ready',action='none',show_when=['helper_ready','nation:2','standing']},
    {control='btn_never',action='none',show_when='never'},
    {control='btn_sit',action='none',show_when=['sitting'],off_zones=[14]},
]
"#,
        );
        let buttons = SubBar::new(&profile).buttons;
        // A single string is a one-term list.
        assert_eq!(buttons[0].show_when, ["helper_locked"]);
        let shown = |player: crate::hud::Player| -> Vec<bool> {
            buttons
                .iter()
                .map(|button| button.show_when.iter().all(|term| player.matches(term)))
                .collect()
        };
        assert_eq!(shown(player(false, false, 2, 1)), [true, false, false, false]);
        assert_eq!(shown(player(true, false, 2, 1)), [false, true, false, false]);
        // One failing term hides the button: the wrong nation, or sitting against `standing`.
        assert_eq!(shown(player(true, false, 1, 1)), [false, false, false, false]);
        assert_eq!(shown(player(true, true, 2, 1)), [false, false, false, true]);
        // `off_zones` blocks the click in those zones only.
        assert!(player(true, true, 2, 1).button_block(&buttons[3]).is_none());
        assert!(player(true, true, 2, 14).button_block(&buttons[3]).is_some());
    }

    const SUBBAR: &str = r#"format=1
design_size=[800,600]
[root]
id='root'
kind='window'
rect=[0,0,200,60]
[[root.children]]
id='base_head'
kind='window'
rect=[0,0,200,20]
[[root.children]]
id='img_head_strip'
kind='image'
rect=[0,0,200,20]
[[root.children]]
id='btn_a'
kind='button'
rect=[0,30,50,50]
"#;

    fn rect(tree: &UiTree, id: &str) -> [i32; 4] {
        tree.node(tree.find([id]).unwrap()).unwrap().rect
    }

    #[test]
    fn hlp_023_locked_helper_collapses_the_head_by_the_measure_height_and_expands_once() {
        let profile = helper_profile(
            "[hlp.subbar]\ncollapse={hide=['base_head','img_head_strip'],shift=['btn_a'],measure='base_head'}",
        );
        let layout = cs_formats::layout::read(SUBBAR.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout.root, UiScale::default());
        let window = |tree: &UiTree| tree.node(tree.root().unwrap()).unwrap().rect;
        let bounds = window(&tree);
        collapse(&profile, &mut tree, bounds, false, 1);
        // Locked: the head hides, `btn_a` moves down by the head's height and the top edge follows; the bottom stays.
        assert!(!tree.is_visible(tree.find(["base_head"]).unwrap()));
        assert!(!tree.is_visible(tree.find(["img_head_strip"]).unwrap()));
        assert_eq!(rect(&tree, "btn_a"), [0, 50, 50, 70]);
        assert_eq!(window(&tree), [0, 20, 200, 60]);
        // Re-evaluating while still locked does not move anything again.
        let bounds = window(&tree);
        collapse(&profile, &mut tree, bounds, false, 1);
        assert_eq!(rect(&tree, "btn_a"), [0, 50, 50, 70]);
        assert_eq!(window(&tree), [0, 20, 200, 60]);
        // Ready: reversed once.
        for _ in 0..2 {
            let bounds = window(&tree);
            collapse(&profile, &mut tree, bounds, true, 1);
            assert!(tree.is_visible(tree.find(["base_head"]).unwrap()));
            assert_eq!(rect(&tree, "btn_a"), [0, 30, 50, 50]);
            assert_eq!(window(&tree), [0, 0, 200, 60]);
        }

        // Without a `measure` control the geometry stays, but the hidden controls still hide.
        let profile =
            helper_profile("[hlp.subbar]\ncollapse={hide=['base_head'],shift=['btn_a'],measure='absent'}");
        let mut tree = UiTree::new(&layout.root, UiScale::default());
        let bounds = window(&tree);
        collapse(&profile, &mut tree, bounds, false, 1);
        assert!(!tree.is_visible(tree.find(["base_head"]).unwrap()));
        assert_eq!(rect(&tree, "btn_a"), [0, 30, 50, 50]);
        assert_eq!(window(&tree), [0, 0, 200, 60]);
    }
}
