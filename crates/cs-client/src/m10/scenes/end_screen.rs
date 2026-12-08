//! End screen artwork (BLC-020 and BLC-021).

// Profile hook: configured texture sets supply the image control IDs.

use std::{
    collections::BTreeMap,
    hash::{BuildHasher, RandomState},
    time::Duration,
};

use cs_formats::layout::NodeKind;
use cs_profile::{Profile, ProfileValue};
use cs_render::texture::LoadState;
use cs_ui::{NodeId, draw::UiDrawList, tree::UiTree, windows::WindowId};

use crate::front::FrontRuntime;

/// The quit frame is prepared once, then held from the first successful present.
#[derive(Debug)]
pub struct EndScreen {
    window: WindowId,
    replacements: Vec<(NodeId, String)>,
    hold: Duration,
    presented: Option<Duration>,
}

impl EndScreen {
    pub fn presented(&mut self, now: Duration) {
        self.presented.get_or_insert(now);
    }

    pub fn is_presented(&self) -> bool {
        self.presented.is_some()
    }

    pub fn finished(&self, now: Duration) -> bool {
        self.presented
            .is_some_and(|shown| now.saturating_sub(shown) >= self.hold)
    }

    /// Prepare the quit frame once the selected assets are resolved. A refused replacement
    /// leaves the authored image available for the same frame.
    pub fn draw(
        &self,
        runtime: &mut FrontRuntime,
        list: &mut UiDrawList,
        mut load: impl FnMut(&str) -> LoadState,
    ) -> Result<bool, cs_ui::text::TextError> {
        if self.is_presented() {
            return Ok(false);
        }
        let Some(window) = runtime.ui.windows.window_mut(self.window) else {
            return Ok(false);
        };
        let mut pending = false;
        for (node, asset) in &self.replacements {
            match load(asset) {
                LoadState::Ready => {
                    if let Some(node) = window.tree.node_mut(*node)
                        && let NodeKind::Image {
                            texture, animated, ..
                        } = &mut node.kind
                    {
                        *texture = Some(asset.clone());
                        *animated = false;
                    }
                }
                LoadState::Loading => pending = true,
                LoadState::Failed => {}
            }
        }
        runtime.controls.draw_layout(&window.tree, list)?;
        for asset in list.quads.iter().filter_map(|quad| quad.texture.asset_id()) {
            pending |= load(asset) == LoadState::Loading;
        }
        Ok(!pending)
    }
}

fn fields(row: &ProfileValue) -> Option<&BTreeMap<String, ProfileValue>> {
    match row {
        ProfileValue::Record(fields) => Some(fields),
        _ => None,
    }
}

fn sets(profile: &Profile) -> &[ProfileValue] {
    profile.list("blc.end_screen.sets").unwrap_or_default()
}

pub(in crate::m10) fn image_control(profile: &Profile, tree: &UiTree, role: &str) -> Option<NodeId> {
    let node = crate::m10::resolve_control(profile, tree, "end_screen", role)?;
    matches!(tree.node(node)?.kind, NodeKind::Image { .. }).then_some(node)
}

impl FrontRuntime {
    /// Hosts call this after closing the session and saving settings.
    pub fn begin_end_screen(&mut self) -> Option<EndScreen> {
        self.content.profile.front_data().windows.get("end_screen")?;
        let window = self.open_window("end_screen", true, false)?;
        let profile = &self.content.profile;
        let tree = &self.ui.windows.window(window)?.tree;
        tree.root()?;
        let sets = sets(profile);
        let replacements = choose_set(sets.len())
            .and_then(|index| sets.get(index))
            .and_then(fields)
            .into_iter()
            .flatten()
            .filter_map(|(role, value)| {
                let asset = crate::m10::profile_str(value)?;
                let node = image_control(profile, tree, role)?;
                Some((node, asset.to_owned()))
            })
            .collect();
        Some(EndScreen {
            window,
            replacements,
            hold: Duration::from_secs_f64(
                profile
                    .float("blc.end_screen.hold")
                    .unwrap_or(1.0)
                    .clamp(0.0, 5.0),
            ),
            presented: None,
        })
    }
}

fn choose_set(count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let random = RandomState::new();
    let count = count as u64;
    // Rejection keeps the distribution even when the number of sets is not a power of two.
    (0..)
        .map(|nonce: u64| random.hash_one(nonce))
        .find(|&value| value >= count.wrapping_neg() % count)
        .map(|value| (value % count) as usize)
}
