//! End screen artwork (BLC-020 and BLC-021).

// Profile hook: configured texture sets supply the image control IDs.

use std::{collections::BTreeMap, time::Duration};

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
        self.ui.windows.window(window)?.tree.root()?;
        // ENG-100: the set is drawn from the front-end stream of the presentation random source.
        let chosen = self.front_choice(sets(&self.content.profile).len());
        let profile = &self.content.profile;
        let tree = &self.ui.windows.window(window)?.tree;
        let sets = sets(profile);
        let replacements = chosen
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

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use cs_formats::layout::registry;
    use cs_profile::{
        MANIFEST_ID, Profile, ProfileSource,
        engine::{engine_tables, profile_schema},
    };
    use cs_testdata::front::login;
    use cs_world::effects::random::{Pcg32, streams};

    use crate::front::{FrontOptions, FrontRuntime, roles::FrontContent, stub::StubConfig};

    const SETS: usize = 5;

    /// The set each of `quits` end screens shows, on a front end with five sets and presentation seed `seed`.
    fn end_sets(seed: u64, quits: usize) -> Vec<usize> {
        let mut source = login::source(false, false).unwrap().with(
            MANIFEST_ID,
            "name='end-fixture'\nversion='1.0.0'\nprofile_api='1.11'\n[parts]\nvalues=['boards_ui']",
        );
        let mut entries = String::from_utf8(
            source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap();
        entries += "[end_screen]\nlayout='ui/end.cslayout'\nplace='centre'\n";
        source.insert(registry::ASSET_ID, entries);
        source.insert(
            "ui/end.cslayout",
            "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,400,300]\n\
             [[root.children]]\nkind='image'\nid='picture'\nrect=[0,0,400,300]\ntexture='ui/layout.ktx2'\n\
             uv=[0,0,400,300]\n",
        );
        let mut boards = String::from("[blc.end_screen]\nsets=[");
        for set in 0..SETS {
            write!(boards, "{{art='ui/set_{set}.ktx2'}},").unwrap();
        }
        boards += "]\n[blc.windows.end_screen.ids]\nart='picture'\n";
        source.insert("profile/ui/boards.toml", boards);
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        front.set_presentation_seed(seed);
        (0..quits)
            .map(|_| {
                front.close_window("end_screen");
                let end = front.begin_end_screen().unwrap();
                let [(_, asset)] = end.replacements.as_slice() else {
                    panic!("one replacement expected: {:?}", end.replacements);
                };
                (0..SETS)
                    .find(|set| *asset == format!("ui/set_{set}.ktx2"))
                    .unwrap()
            })
            .collect()
    }

    /// ENG-100, BLC-020 (Q-1689): the end-screen set is drawn from the front-end stream (2⁶³ + 9) seeded with the
    /// presentation seed, one word per end screen: the same seed shows the same sets, and they follow the stream's
    /// next words.
    #[test]
    fn eng_100_blc_020_end_screen_set_draws_from_the_front_stream() {
        let mut stream = Pcg32::new(23, streams::FRONT);
        let expected: Vec<usize> = (0..12).map(|_| stream.integer(SETS as u32) as usize).collect();
        assert_eq!(end_sets(23, 12), expected);
        assert_eq!(end_sets(23, 12), expected, "the same seed gives the same sets");
        assert_ne!(end_sets(24, 12), expected, "the sets follow the seed");
    }
}
