//! Journal tabs, quest tree, guide and tracked quest rows.

use super::*;

#[path = "guide_search.rs"]
mod guide_search;

use guide_search::GuideMode;
pub(super) use guide_search::GuideSearch;

#[cfg(test)]
#[path = "tracker_tests.rs"]
mod tracker_tests;

impl FrontRuntime {
    pub(super) fn nqp_journal_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let tabs = &self.content.profile.front_data().helper.tabs;
        if tabs.is_empty() {
            return;
        }
        let action = self.nqp.journal_action.take();
        let allowed = self.nqp_helper_allowed();
        if action.is_some() && !allowed {
            self.note_window_refusal(JOURNAL, "nqp.helper.requires");
        }
        let existing = self.nqp_window(JOURNAL);
        let window = existing.or_else(|| {
            if action.is_some() && allowed {
                self.open_window(JOURNAL, true, false)
            } else {
                None
            }
        });
        let Some(window) = window else { return };
        let newly_opened = existing.is_none();
        let visible = self
            .ui
            .windows
            .window(window)
            .is_some_and(|window| window.visible());
        let cause = if escape == Some(window) {
            Some("escape")
        } else if self.nqp_clicked(frame, JOURNAL, "btn_close") {
            Some("close")
        } else {
            action
        };
        if visible
            && allowed
            && action != Some("open")
            && !newly_opened
            && let Some(cause) = cause
        {
            if self.settings.draft_open(JOURNAL) {
                let text = crate::front::SettingsStrings::new(&self.content, &self.options.language);
                if cause == "escape" {
                    self.settings.escape(&mut self.ui.windows, &text);
                } else if cause == "close" {
                    self.ui.windows.hide_immediately(window);
                } else {
                    let nation = self.cursor_nation();
                    self.settings.toggle(&mut self.ui.windows, JOURNAL, nation, &text);
                }
                if self
                    .ui
                    .windows
                    .window(window)
                    .is_some_and(|window| window.visible())
                {
                    return;
                }
            } else {
                self.ui.windows.hide_immediately(window);
            }
            self.remember_nqp_tab(cause);
            return;
        }
        if !visible {
            if action.is_none() {
                if self.nqp.quests.journal.is_some()
                    && self.nqp.quests.viewer.is_none()
                    && self.nqp.quests.map.is_none()
                {
                    self.remember_nqp_tab("other");
                }
                return;
            }
            if !allowed {
                return;
            }
            self.ui.windows.show(window, false);
            self.ui.windows.focus(window);
        }
        if self.nqp.quests.journal != Some(window) {
            self.nqp.quests.journal = Some(window);
            if self.settings.draft_open(JOURNAL)
                && let Some(tab) = self
                    .content
                    .profile
                    .front_data()
                    .helper
                    .tabs
                    .iter()
                    .position(|tab| tab.name == "options")
            {
                self.nqp.quests.tab = tab;
            }
            self.reset_nqp_guide();
            let keep = std::mem::take(&mut self.nqp.quests.keep_journal_talk);
            self.draw_nqp_tabs(keep);
            self.nqp_guide_tab_shown();
            self.draw_nqp_journal();
        }
        let tabs = &self.content.profile.front_data().helper.tabs;
        let selected = tabs.iter().position(|tab| {
            self.ui
                .windows
                .window(window)
                .and_then(|window| window.tree.find(tab.button.split('/')))
                .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
        });
        if let Some(index) = selected {
            self.nqp.quests.tab = index;
            self.draw_nqp_tabs(false);
            self.nqp_guide_tab_shown();
            self.draw_nqp_journal();
        }
        let tab = tabs_name(self);
        match tab {
            Some("quests") => {
                let tree = self.nqp_control(JOURNAL, "tree_list");
                // A double click on a quest row, off its track box, opens the viewer (the rows as the tree lays
                // them out, Q-1807).
                if frame.input.left.double
                    && let Some(point) = frame.input.cursor
                    && let Some((tree, id)) =
                        tree.and_then(|id| Some((&self.ui.windows.window(window)?.tree, id)))
                    && tree
                        .node(id)
                        .is_some_and(|node| cs_ui::placement::contains(node.rect, point))
                    && let Some(quest) = self
                        .controls
                        .tree_rows(tree, id)
                        .into_iter()
                        .find(|row| cs_ui::placement::contains(row.hit, point))
                        .filter(|row| {
                            !row.trailing
                                .is_some_and(|(_, rect)| cs_ui::placement::contains(rect, point))
                        })
                        .and_then(|row| self.nqp.quests.journal_rows.get(&row.node))
                        .copied()
                {
                    self.open_journal_viewer(quest);
                    return;
                }
                for event in &frame.events {
                    match event {
                        UiEvent::Toggled { node, .. } | UiEvent::Click { node } => {
                            if let Some(&quest) = self.nqp.quests.journal_checks.get(node) {
                                self.toggle_nqp_track(quest);
                                return;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("guide") => {
                self.nqp_guide_modes_input(frame);
                let entry = self.nqp_control(JOURNAL, "edit_level");
                let submitted = entry.is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }));
                let search = submitted || self.nqp_clicked(frame, JOURNAL, "btn_check");
                let mode = self.nqp.quests.search.mode;
                if search && mode != GuideMode::Level {
                    self.search_nqp_guide_text(mode);
                } else if search {
                    let level = entry
                        .and_then(|id| {
                            self.ui
                                .windows
                                .window(window)?
                                .tree
                                .node(id)?
                                .text
                                .as_ref()?
                                .parse::<u32>()
                                .ok()
                        })
                        .unwrap_or_default();
                    if level > 0 {
                        let above = self.content.profile.int("nqp.guide.above").unwrap_or(5) as u16;
                        let max = self
                            .player
                            .as_ref()
                            .map_or(0, |player| player.character.summary.level)
                            .saturating_add(above);
                        if level > u32::from(max) {
                            self.nqp_box(
                                "nqp.guide.limit",
                                self.nqp_text(
                                    "quests.guide.too_high",
                                    &[("levels", Arg::UInt(above.into()))],
                                ),
                                false,
                            );
                        }
                        self.search_nqp_guide(level.min(u32::from(max)) as u16);
                    }
                }
                self.refresh_nqp_guide_matches();
                let size = self.nqp_guide_size();
                let pages = self.nqp.quests.guide.len().div_ceil(size);
                // Q-2501: while `edit_page` has the keyboard the turns and Enter count from the page entered in it.
                let from = self
                    .nqp_guide_page_entry(pages)
                    .unwrap_or(self.nqp.quests.guide_page);
                let entered = self
                    .nqp_control(JOURNAL, "edit_page")
                    .is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }));
                if pages > 0
                    && (self.nqp_clicked(frame, JOURNAL, "btn_down")
                        || self.nqp_clicked(frame, JOURNAL, "btn_up"))
                {
                    self.nqp.quests.guide_page = if self.nqp_clicked(frame, JOURNAL, "btn_up") {
                        (from + 1).min(pages - 1)
                    } else {
                        from.saturating_sub(1)
                    };
                    self.draw_nqp_guide();
                } else if entered {
                    // Without results this puts the empty entry back.
                    self.nqp.quests.guide_page = from;
                    self.draw_nqp_guide();
                }
                for slot in 0..size {
                    let index = self.nqp.quests.guide_page * size + slot;
                    let Some(&id) = self.nqp.quests.guide.get(index) else {
                        break;
                    };
                    if self
                        .content
                        .profile
                        .bool("nqp.guide.title_opens_viewer")
                        .unwrap_or(true)
                        && self.nqp_clicked(frame, JOURNAL, &format!("btn_title{slot}"))
                    {
                        self.open_journal_viewer(id);
                        return;
                    }
                    // Q-2618: the place of the giver entry that fits the player, else the quest's.
                    if self.nqp_clicked(frame, JOURNAL, &format!("btn_select_{slot}"))
                        && let Some(location) =
                            self.nqp_quest(id).and_then(|row| self.nqp_quest_location(row))
                    {
                        self.open_nqp_map(location);
                        return;
                    }
                }
            }
            _ => {}
        }
    }

    pub(in crate::front) fn nqp_helper_allowed(&self) -> bool {
        if self.nqp.helper_ready {
            return true;
        }
        let Some(value) = self.content.profile.get("nqp.helper.requires") else {
            return true;
        };
        let Some(cs_profile::ProfileValue::Int(quest)) = crate::m10::field(value, "quest") else {
            return true;
        };
        let needed = crate::m10::field(value, "status").and_then(crate::m10::profile_str);
        self.nqp.quests.record(*quest as u32).is_some_and(|record| {
            needed
                == Some(match record.status {
                    QuestStatus::Available => "available",
                    QuestStatus::Active => "active",
                    QuestStatus::Ready => "ready",
                    QuestStatus::Done => "done",
                })
        })
    }

    pub(in crate::front) fn helper_journal_action(&mut self, cause: &'static str) {
        self.nqp.journal_action = Some(cause);
    }

    pub(in crate::front) fn nqp_journal_tab(&self) -> Option<usize> {
        let id = self.nqp.quests.journal?;
        self.ui
            .windows
            .window(id)?
            .accepts_input()
            .then_some(self.nqp.quests.tab)
    }

    pub(super) fn remember_nqp_tab(&mut self, cause: &str) {
        let mode = self
            .content
            .profile
            .str(&format!("nqp.helper.reopen.{cause}"))
            .unwrap_or(if matches!(cause, "other" | "toggle_keep") {
                "keep"
            } else {
                "first"
            });
        if mode != "keep" {
            self.nqp.quests.tab = 0;
        }
        self.nqp.quests.keep_journal_talk = mode != "first";
        self.nqp.quests.journal = None;
    }

    fn draw_nqp_tabs(&mut self, keep_talk: bool) {
        let Some(id) = self.nqp.quests.journal else { return };
        let tabs = &self.content.profile.front_data().helper.tabs;
        if let Some(window) = self.ui.windows.window_mut(id) {
            let tree = &mut window.tree;
            let active = tabs.get(self.nqp.quests.tab);
            for tab in tabs {
                for group in &tab.groups {
                    if let Some(node) = tree.find(group.split('/')) {
                        tree.set_hidden(node, active.is_none_or(|active| !active.groups.contains(group)));
                    }
                }
                if let Some(node) = tree
                    .find(tab.button.split('/'))
                    .and_then(|node| tree.node_mut(node))
                {
                    // HLP-012, NQP-048: the shown tab's button is checked, so it stays down whatever passes over it,
                    // and every other one is released, a toggle the player pressed earlier included. UIS-030A (#234):
                    // the look comes with the checked state, so a released tab under the pointer keeps its hover.
                    node.set_checked(active.is_some_and(|active| active.name == tab.name));
                }
            }
        }
        if keep_talk {
            return;
        }
        // The talk row follows the same nation as the per-nation controls (HUD-002), including the
        // default nation before a character is in the world.
        let nation = self.nqp_nation();
        let talk = self.content.profile.list("nqp.helper.tabs").unwrap_or_default().get(self.nqp.quests.tab)
            .and_then(|tab| crate::m10::field(tab, "talk")).and_then(|value| {
                let cs_profile::ProfileValue::List(rows) = value else { return None };
                rows.iter().find(|row| matches!(crate::m10::field(row, "nation"), Some(cs_profile::ProfileValue::Int(value)) if *value == i64::from(nation)))
            });
        let text = talk
            .and_then(|row| crate::m10::field(row, "text"))
            .and_then(crate::m10::profile_str)
            // Personalised like the other quest texts: `{self}`, `{top_clan}` (NQP-048; Q-1565).
            .map(|id| self.nqp_personal(id, &[]))
            .unwrap_or_default();
        let portrait = talk
            .and_then(|row| crate::m10::field(row, "portrait"))
            .and_then(|value| {
                let cs_profile::ProfileValue::Int(id) = value else {
                    return None;
                };
                Some(*id as u32)
            })
            .unwrap_or_default();
        self.nqp_set_text(JOURNAL, "txt_talk", text);
        self.nqp_texture(JOURNAL, "img_portrait", self.nqp_portrait(portrait).0);
    }

    pub(super) fn draw_nqp_journal(&mut self) {
        let Some(window) = self.nqp.quests.journal else {
            return;
        };
        let Some(tree_id) = self.nqp_control(JOURNAL, "tree_list") else {
            return;
        };
        let include_ungrouped = self.content.profile.bool("nqp.journal.ungrouped").unwrap_or(true);
        let mut quests = self
            .nqp
            .quests
            .records
            .current
            .values()
            .filter_map(|record| {
                if !tracked_status(record.status) {
                    return None;
                }
                let quest = self.nqp_quest(record.quest)?;
                if !matches!(enumeration(quest.get("list")), Some("shown" | "no_guide")) {
                    return None;
                }
                let heading = self.nqp_quest_heading(quest);
                if heading.is_none() && !include_ungrouped {
                    return None;
                }
                let title = self.nqp_quest_text(quest, GiverValue::Title);
                let suffix = self.nqp_status_suffix(Some(record.status)).unwrap_or_default();
                let label = format!("{title}    {suffix}");
                Some((heading, record.quest, label))
            })
            .collect::<Vec<_>>();
        quests.sort_by(|left, right| (&left.0, left.1).cmp(&(&right.0, right.1)));
        self.nqp_set_text(
            JOURNAL,
            "txt_quest_count",
            self.nqp_text(
                "quests.journal.count",
                &[("count", Arg::UInt(quests.len() as u64))],
            ),
        );
        // NQP-048: the quest tab's own `txt_default` (the helper's other tabs carry their own), looked up within the
        // group holding `tree_list`.
        let default_text = self
            .ui
            .windows
            .window(window)
            .and_then(|found| {
                let tree = &found.tree;
                tree.find_from(tree.node(tree_id)?.parent()?, ["txt_default"])
            })
            .or_else(|| self.nqp_control(JOURNAL, "txt_default"));
        let parts = self.journal_row_parts(window, tree_id, default_text);
        if parts.check.is_none() && !quests.is_empty() {
            tracing::warn!(
                template = CHECK_TEMPLATE,
                "quest rows drawn without track boxes: the layout is not registered"
            );
        }
        let Some(window) = self.ui.windows.window_mut(window) else {
            return;
        };
        let tree = &mut window.tree;
        let template = default_text.or_else(|| tree.find(["txt_default"]));
        // NQP-048: `txt_default` is the tab's hidden text: only its copies (the rows) are drawn.
        if let Some(id) = template {
            tree.set_hidden(id, true);
        }
        let default = template
            .and_then(|id| tree.node(id))
            .and_then(|node| {
                let NodeKind::Text(text) = &node.kind else {
                    return None;
                };
                Some(text.clone())
            })
            .unwrap_or_else(default_text_spec);
        tree.clear_tree_rows(tree_id);
        if let Some(node) = tree.node_mut(tree_id)
            && let ControlState::Tree(state) = &mut node.control
        {
            // Q-1807: rows step by max(the template button's height, the text's) + the item gap, and a heading's
            // text starts 3 px right of its button. Q-2190: the first row starts the item gap right of the tree, and
            // each row's text draws by `txt_default`'s alignment in its rectangle.
            state.metrics = cs_ui::controls::tree::RowMetrics {
                min_pitch: parts.min_pitch,
                button_gap: 3,
                item_gap: 3,
                aligned_text: true,
            };
        }
        self.nqp.quests.journal_checks.clear();
        self.nqp.quests.journal_rows.clear();
        let mut last_heading = None;
        let mut parent = tree_id;
        for (heading, quest, label) in quests {
            if heading != last_heading {
                last_heading = heading;
                parent = tree_id;
                if let Some((_, _, label)) = &last_heading
                    && let Some(node) = append_journal_row(tree, tree_id, &default, parts.item_size, label)
                {
                    for button in &parts.heading {
                        tree.append_layout(node, button);
                    }
                    if let Some(node) = tree.node_mut(node)
                        && let ControlState::TreeNode(state) = &mut node.control
                    {
                        state.expanded = true;
                    }
                    parent = node;
                }
            }
            let Some(row) = append_journal_row(tree, parent, &default, parts.item_size, &label) else {
                continue;
            };
            self.nqp.quests.journal_rows.insert(row, quest);
            let indent = if parent == tree_id { 0 } else { TREE_INDENT };
            let Some(check) = parts.track_box(indent) else {
                continue;
            };
            if let Some(button) = tree.append_layout(row, &check) {
                if let Some(node) = tree.node_mut(button) {
                    node.set_checked(self.nqp.quests.tracked.contains(&quest));
                }
                if let Some(node) = tree.node_mut(row)
                    && let ControlState::TreeNode(state) = &mut node.control
                {
                    state.trailing = Some(button);
                }
                self.nqp.quests.journal_checks.insert(button, quest);
            }
        }
    }

    /// The pieces NQP-048 copies into the quest list's rows (Q-1807), from the helper's layout and the
    /// `check_button` template layout.
    fn journal_row_parts(&self, window: WindowId, tree_id: NodeId, default_text: Option<NodeId>) -> RowParts {
        let live = self.ui.windows.window(window);
        let root = live
            .and_then(|window| self.ui.windows.layout(window.layout_asset()?))
            .map(|layout| &layout.root);
        let node = |id: Option<NodeId>| layout_node(&live?.tree, root?, id?);
        let tree_layout = node(Some(tree_id));
        let heading = live
            .zip(root)
            .map(|(live, root)| tree_heading_buttons(&live.tree, root, tree_id))
            .unwrap_or_default();
        let width = |rect: Option<Rect>| rect.map(|[l, _, r, _]| r - l);
        let check = self
            .ui
            .windows
            .registered_layout(CHECK_TEMPLATE, self.nqp_nation())
            .and_then(|layout| {
                // LAY-030: among the root's direct children, the last of duplicates, IDs without case.
                layout
                    .root
                    .children
                    .iter()
                    .rev()
                    .find(|child| child.id.eq_ignore_ascii_case("btn_check"))
            })
            .cloned();
        RowParts {
            min_pitch: heading_min_pitch(&heading),
            heading,
            item_width: width(node(default_text).map(|text| text.rect)),
            item_size: node(default_text).map(|text| {
                let [l, t, r, b] = text.rect;
                [r - l, b - t]
            }),
            tree_width: width(tree_layout.map(|tree| tree.rect)).unwrap_or_default(),
            check,
        }
    }

    fn nqp_guide_size(&self) -> usize {
        self.content
            .profile
            .int("nqp.guide.per_page")
            .unwrap_or(3)
            .clamp(1, 10) as usize
    }

    fn search_nqp_guide(&mut self, level: u16) {
        self.nqp.quests.guide = self.nqp_guide_quests(level);
        self.nqp.quests.guide_page = 0;
        self.draw_nqp_guide();
    }

    /// The quests the guide lists for level `level` (NQP-048), by the `guide_order` of the giver entry that fits the
    /// player, else the quest's own (Q-2620); quests without either follow the others in the table's order (Q-2617).
    fn nqp_guide_quests(&self, level: u16) -> Vec<u32> {
        let level = u64::from(level);
        let mut quests: Vec<_> = self
            .content
            .tables
            .get("quests")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let min = number(row.get("guide_min"))
                    .filter(|&n| n != 0)
                    .or_else(|| number(row.get("level_min")))
                    .unwrap_or(1);
                let max = number(row.get("guide_max"))
                    .filter(|&n| n != 0)
                    .or_else(|| number(row.get("level_max")))
                    .unwrap_or(0);
                (matches!(enumeration(row.get("list")), Some("shown" | "no_journal"))
                    && level >= min
                    && (max == 0 || level <= max)
                    && self.nqp_may_start(row, true))
                .then(|| {
                    let order = number(self.nqp_quest_value(row, GiverValue::GuideOrder));
                    number(row.get("id")).map(|id| ((order.is_none(), order), id as u32))
                })
                .flatten()
            })
            .collect();
        // A stable sort: equal orders, and the quests without one, keep the table's order.
        quests.sort_by_key(|&(order, _)| order);
        quests.into_iter().map(|(_, id)| id).collect()
    }

    fn draw_nqp_guide(&mut self) {
        let size = self.nqp_guide_size();
        let page = self.nqp.quests.guide_page;
        let pages = self.nqp.quests.guide.len().div_ceil(size);
        // Q-2501: with `edit_page` the page shows in it, and `text_page` carries `quests.guide.pages`.
        let page_entry = self.nqp_control(JOURNAL, "edit_page").is_some();
        let label = if pages == 0 {
            String::new()
        } else {
            self.nqp_text(
                if page_entry {
                    "quests.guide.pages"
                } else {
                    "quests.guide.page"
                },
                &[
                    // Numbers, for `{page:int}` slots (STR-010; Q-1565).
                    ("page", Arg::UInt(page as u64 + 1)),
                    ("pages", Arg::UInt(pages as u64)),
                ],
            )
        };
        self.nqp_set_text(JOURNAL, "text_page", label);
        if page_entry {
            let shown = if pages == 0 {
                String::new()
            } else {
                (page + 1).to_string()
            };
            self.nqp_set_text(JOURNAL, "edit_page", shown);
            self.set_nqp_entry_digits("edit_page", Some(true));
        }
        for slot in 0..10 {
            let quest = (slot < size)
                .then(|| self.nqp.quests.guide.get(page * size + slot))
                .flatten()
                .and_then(|&id| self.nqp_quest(id));
            // Q-2618: the title, summary and place of the giver entry that fits the player, else the quest's.
            let title = quest
                .map(|row| self.nqp_quest_text(row, GiverValue::Title))
                .unwrap_or_default();
            let summary = quest
                .map(|row| self.nqp_quest_text(row, GiverValue::Summary))
                .unwrap_or_default();
            let map = quest
                .and_then(|row| self.nqp_quest_location(row))
                .is_some_and(|id| self.nqp_location(id).is_some());
            let level = quest
                .and_then(|row| {
                    let level = number(row.get("level_min"))?;
                    let experience = number(row.get("experience_min")).unwrap_or_default();
                    let progress = self
                        .content
                        .tables
                        .get("levels")
                        .and_then(|table| table.get(level as u32))
                        .and_then(|need| number(need.get("experience")))
                        .filter(|&denominator| denominator > 0)
                        .map(|denominator| u128::from(experience) * 100 / u128::from(denominator));
                    // Numbers, for `{level:int}` and `{percent:int}` slots (STR-010; Q-1565). Without a
                    // `levels` row the percent shows nothing, as before.
                    Some(self.nqp_text(
                        "quests.guide.level",
                        &[
                            ("level", Arg::UInt(level)),
                            ("percent", progress.map_or(Arg::Blank, Arg::WideUInt)),
                        ],
                    ))
                })
                .unwrap_or_default();
            let present = quest.is_some();
            self.nqp_set_text(JOURNAL, &format!("btn_title{slot}"), title);
            self.nqp_hidden(JOURNAL, &format!("btn_title{slot}"), !present);
            self.nqp_set_text(JOURNAL, &format!("text_guide{slot}"), summary);
            self.nqp_set_text(JOURNAL, &format!("text_lvexp_{slot}"), level);
            self.nqp_hidden(JOURNAL, &format!("btn_select_{slot}"), !map);
        }
    }

    /// NQP-049, NQP-049A: how many quests the tracker holds, `nqp.tracker.max`: 1 to 16, or 1 to 100 with
    /// `nqp.tracker.per_page`.
    pub(crate) fn nqp_tracker_max(&self) -> usize {
        let limit = if self.nqp_tracker_per_page() > 0 { 100 } else { 16 };
        self.content
            .profile
            .int("nqp.tracker.max")
            .unwrap_or(4)
            .clamp(1, limit) as usize
    }

    /// NQP-049A: the quests a tracker page shows, `nqp.tracker.per_page`; 0 for no pages.
    fn nqp_tracker_per_page(&self) -> usize {
        self.content
            .profile
            .int("nqp.tracker.per_page")
            .unwrap_or(0)
            .clamp(0, 16) as usize
    }

    /// NQP-049A: whether a newly tracked or restored quest starts folded, `nqp.tracker.starts_folded`.
    pub(super) fn nqp_tracker_starts_folded(&self) -> bool {
        self.content
            .profile
            .bool("nqp.tracker.starts_folded")
            .unwrap_or(true)
    }

    /// The tracked quests the tracker lists: those with a record, in tracking order.
    fn nqp_tracker_listed(&self) -> Vec<u32> {
        self.nqp
            .quests
            .tracked
            .iter()
            .copied()
            .filter(|&id| self.nqp.quests.record(id).is_some())
            .collect()
    }

    fn toggle_nqp_track(&mut self, quest: u32) {
        let max = self.nqp_tracker_max();
        if self.nqp.quests.tracked.contains(&quest) {
            // Untracking the last quest of the last page goes back one page: the draw keeps the page in range
            // (NQP-049A).
            self.nqp.quests.tracked.retain(|id| *id != quest);
            self.nqp.quests.folded.remove(&quest);
        } else if self.nqp.quests.tracked.len() < max {
            let per_page = self.nqp_tracker_per_page();
            let listed = self.nqp_tracker_listed().len();
            self.nqp.quests.tracked.push(quest);
            // A newly tracked quest starts folded: its fold button shows its progress lines (Q-1799), unless
            // `nqp.tracker.starts_folded` is false (NQP-049A).
            if self.nqp_tracker_starts_folded() {
                self.nqp.quests.folded.insert(quest);
            }
            // NQP-049A (Q-2548): tracking a quest when the pages up to the current one are full goes one page on,
            // not to the last one.
            let page = self.nqp.quests.tracker_page.max(1);
            if per_page > 0 && listed >= page * per_page {
                self.nqp.quests.tracker_page = page + 1;
            }
        } else {
            let colour = self.nqp_colour("nqp.tracker.full_colour");
            self.nqp_info(self.nqp_text("quests.tracker.full", &[]), colour);
        }
        self.save_nqp_tracked();
        self.draw_nqp_journal();
        self.draw_nqp_tracker();
    }

    pub(super) fn save_nqp_tracked(&mut self) {
        if self.content.profile.bool("nqp.tracker.save").unwrap_or(true) {
            let value = toml::Value::Array(
                self.nqp
                    .quests
                    .tracked
                    .iter()
                    .map(|&quest| toml::Value::Integer(quest.into()))
                    .collect(),
            );
            if let Err(error) = self.settings.store.commit("quests.tracked", value) {
                tracing::debug!(%error, "tracked quests could not be saved");
            }
        }
    }

    /// REF-020A (Q-1793): a replay start's tracker, as the per-character restore leaves it (NQP-049): the tracked
    /// quests, kept in the character setting `quests.tracked` as a player's tracking keeps them (when
    /// `nqp.tracker.save`), with the restore marked done so it does not replace them; `minimized` shows the bar alone,
    /// as `btn_mini` leaves it. The caller has checked the quests against `nqp.tracker.max` and the start's states.
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn restore_replay_tracker(&mut self, quests: &[u32], minimized: bool) {
        self.nqp.quests.tracked = quests.to_vec();
        // Restored quests start folded, as the per-character restore leaves them (Q-1799, NQP-049A).
        self.nqp.quests.folded = if self.nqp_tracker_starts_folded() {
            quests.iter().copied().collect()
        } else {
            BTreeSet::new()
        };
        self.nqp.quests.tracking_loaded = true;
        self.save_nqp_tracked();
        self.nqp.quests.tracker_minimized = minimized;
        self.draw_nqp_journal();
        self.draw_nqp_tracker();
    }

    pub(super) fn nqp_tracker_input(&mut self, frame: &UiFrame) {
        if self.nqp_clicked(frame, TRACKER, "btn_close") {
            self.nqp.quests.tracked.clear();
            self.nqp.quests.folded.clear();
            self.save_nqp_tracked();
            self.draw_nqp_journal();
            self.draw_nqp_tracker();
        } else if self.nqp_clicked(frame, TRACKER, "btn_mini") || self.nqp_clicked(frame, TRACKER, "btn_max")
        {
            self.nqp.quests.tracker_minimized = !self.nqp.quests.tracker_minimized;
            self.draw_nqp_tracker();
        } else if self.nqp_clicked(frame, TRACKER, "btn_page_prev")
            || self.nqp_clicked(frame, TRACKER, "btn_page_next")
        {
            // NQP-049A: the page turns do nothing at either end, nor without pages.
            let per_page = self.nqp_tracker_per_page();
            let pages = self.nqp_tracker_listed().len().div_ceil(per_page.max(1)).max(1);
            let page = self.nqp.quests.tracker_page.clamp(1, pages);
            let turned = if self.nqp_clicked(frame, TRACKER, "btn_page_next") {
                (page + 1).min(pages)
            } else {
                page.saturating_sub(1).max(1)
            };
            if per_page > 0 && turned != page {
                self.nqp.quests.tracker_page = turned;
                self.draw_nqp_tracker();
            }
        } else if self.nqp_clicked(frame, TRACKER, "btn_back") {
            // NQP-049A: `btn_back` hides and shows `img_back`.
            self.nqp.quests.tracker_back_hidden = !self.nqp.quests.tracker_back_hidden;
            self.draw_nqp_tracker();
        } else if let Some(id) = frame.events.iter().find_map(|event| {
            let UiEvent::Click { node } = event else {
                return None;
            };
            self.nqp.quests.tracker_titles.get(node).copied()
        }) {
            // NQP-049A: a quest's title button opens it in the viewer, as the journal's row does.
            self.open_journal_viewer(id);
        } else if let Some(id) = frame.events.iter().find_map(|event| {
            let UiEvent::Click { node } = event else {
                return None;
            };
            self.nqp.quests.tracker_buttons.get(node).copied()
        }) {
            if !self.nqp.quests.folded.remove(&id) {
                self.nqp.quests.folded.insert(id);
            }
            self.draw_nqp_tracker();
        }
    }

    pub(super) fn draw_nqp_tracker(&mut self) {
        let Some(id) = self.nqp_window(TRACKER) else {
            return;
        };
        let listed = self.nqp_tracker_listed();
        if listed.is_empty() {
            self.ui.windows.hide_immediately(id);
            return;
        }
        let [
            parent,
            text,
            title_button,
            middle,
            bottom,
            bar_title,
            open_button,
            close_button,
            quest_button,
            bar_page,
            back,
        ] = [
            "bar_list",
            "txt_line",
            "btn_line_title",
            "img_middle",
            "img_bottom",
            "bar_title",
            "btn_line_open",
            "btn_line_close",
            "btn_line_quest",
            "bar_page",
            "img_back",
        ]
        .map(|role| self.nqp_control(TRACKER, role));
        // NQP-049A: without any fold button the quests are always unfolded.
        let folds = title_button.is_some() || open_button.is_some() || close_button.is_some();
        // NQP-049A: with `nqp.tracker.per_page` the list shows the current page's quests; the page stays in range.
        let per_page = self.nqp_tracker_per_page();
        let page = (per_page > 0).then(|| {
            let page = self
                .nqp
                .quests
                .tracker_page
                .clamp(1, listed.len().div_ceil(per_page));
            self.nqp.quests.tracker_page = page;
            page
        });
        let shown = match page {
            Some(page) => listed.chunks(per_page).nth(page - 1).unwrap_or_default(),
            None => &listed[..],
        };
        let bytes = self.content.profile.int("nqp.tracker.title_bytes").unwrap_or(20) as usize;
        let tracked = shown
            .iter()
            .filter_map(|&id| {
                let record = self.nqp.quests.record(id)?;
                let title = self.nqp_quest_title(id);
                let suffix = self.nqp_status_suffix(Some(record.status)).unwrap_or_default();
                let title = tracker_title(&title, bytes, &suffix);
                let folded = folds && self.nqp.quests.folded.contains(&id);
                let lines = if folded {
                    Vec::new()
                } else {
                    self.nqp
                        .quests
                        .progress
                        .get(&id)
                        .into_iter()
                        .flatten()
                        .map(|row| self.nqp_progress_line(row))
                        .collect()
                };
                let ready = record.status == QuestStatus::Ready;
                Some((id, title, lines, ready, folded))
            })
            .collect::<Vec<_>>();
        self.nqp_set_text(TRACKER, "str_title", listed.len().to_string());
        if let Some(page) = page {
            self.nqp_set_text(TRACKER, "text_page", page.to_string());
        }
        let minimized = self.nqp.quests.tracker_minimized;
        self.nqp_hidden(TRACKER, "bar_list", minimized);
        self.nqp_hidden(TRACKER, "btn_max", !minimized);
        self.nqp_hidden(TRACKER, "btn_mini", minimized);
        // NQP-049A: `bar_page` is hidden with the list (Q-2548).
        self.nqp_hidden(TRACKER, "bar_page", minimized);
        let colours = ["title", "title_ready", "line", "line_ready"].map(|role| {
            self.content
                .profile
                .get("nqp.tracker.colours")
                .and_then(|value| crate::m10::field(value, role))
                .and_then(|value| match value {
                    cs_profile::ProfileValue::Int(value) => u32::try_from(*value).ok(),
                    _ => None,
                })
                .unwrap_or(0xffff_ffff)
        });
        // Copies keep their template's x and their offset within the row (Q-1799): the title line and the progress
        // lines at the text template's x, the fold button at its template's x on the title's row.
        let places = match (parent, text) {
            (Some(list), Some(line)) => self.ui.windows.window(id).and_then(|window| {
                let root = &self.ui.windows.layout(window.layout_asset()?)?.root;
                let place = |node: NodeId| {
                    let origin = layout_origin(&window.tree, root, node)?;
                    let [l, t, r, b] = layout_node(&window.tree, root, node)?.rect;
                    Some((origin, [r - l, b - t]))
                };
                let [px, py] = place(list)?.0;
                let [line, title, open, close, quest] =
                    [Some(line), title_button, open_button, close_button, quest_button]
                        .map(|node| node.and_then(place));
                let top = [line, title, open, close]
                    .into_iter()
                    .flatten()
                    .map(|([_, y], _)| y)
                    .min()?;
                let relative = |place: Option<([i32; 2], [i32; 2])>| {
                    place.map(|([x, y], size)| TrackerPlace {
                        at: [x - px, y - top],
                        size,
                    })
                };
                // NQP-049A: `bar_page` keeps its x; its position at the list's top, relative to its parent.
                let bar = bar_page.and_then(|bar| {
                    let holder = window.tree.node(bar)?.parent()?;
                    let [bx, _] = layout_origin(&window.tree, root, bar)?;
                    let [hx, hy] = layout_origin(&window.tree, root, holder)?;
                    Some((bar, holder, [bx - hx, py - hy]))
                });
                Some(TrackerPlaces {
                    text: relative(line)?,
                    title: relative(title),
                    open: relative(open),
                    close: relative(close),
                    quest: relative(quest),
                    bar,
                })
            }),
            _ => None,
        };
        let mut tracker_end = None;
        // NQP-049A: the rows are drawn whether or not the layout has a fold button.
        if let (Some(parent), Some(text), Some(places)) = (parent, text, places)
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            let tree = &mut window.tree;
            for row in self.nqp.quests.tracker_rows.drain(..) {
                tree.remove_subtree(row);
            }
            self.nqp.quests.tracker_buttons.clear();
            self.nqp.quests.tracker_titles.clear();
            for template in [Some(text), title_button, open_button, close_button, quest_button]
                .into_iter()
                .flatten()
            {
                tree.set_hidden(template, true);
            }
            if let Some(parent) = tree.node_mut(parent) {
                parent.pointer_children = true;
            }
            use cs_ui::text::TextMetrics;
            let scale = tree.scale();
            // NQP-049A: with `nqp.tracker.row_gap` the rows are the text template's height + the gap apart.
            let row_gap = self.content.profile.int("nqp.tracker.row_gap");
            let pitch = match (row_gap, tree.node(text).map(|node| &node.kind)) {
                (Some(gap), _) => (places.text.size[1] + gap.clamp(0, 16) as i32).max(1),
                (None, Some(NodeKind::Text(spec))) => {
                    let height = self
                        .controls
                        .text_metrics()
                        .measure(&spec.font, 1.0, " ")
                        .line_height;
                    height.round().max(1.0) as i32 + 1
                }
                _ => 1,
            };
            let [text_x, text_dy] = places.text.at;
            let mut y = 0;
            // Copies drop the template's control ID, so that the role still resolves to the template.
            let line = |tree: &mut cs_ui::tree::UiTree, y: i32, text_value: String, colour: u32| {
                let node = tree.copy_subtree(text, parent, [text_x, y + text_dy])?;
                if let Some(node) = tree.node_mut(node) {
                    node.control_id.clear();
                    node.text = Some(text_value);
                    if let NodeKind::Text(spec) = &mut node.kind {
                        spec.colour = colour;
                    }
                }
                Some(node)
            };
            let copy = |tree: &mut cs_ui::tree::UiTree, template: NodeId, [x, y]: [i32; 2]| {
                let node = tree.copy_subtree(template, parent, [x, y])?;
                if let Some(copy) = tree.node_mut(node) {
                    copy.control_id.clear();
                }
                Some(node)
            };
            for (quest, title, lines, ready, folded) in tracked {
                let colour = if ready { colours[1] } else { colours[0] };
                if let Some(node) = line(tree, y, title, colour) {
                    self.nqp.quests.tracker_rows.push(node);
                }
                // NQP-049A: `btn_line_open` on a folded quest and `btn_line_close` on an unfolded one, each at its
                // own template's x; else `btn_line_title`. Copied after the title so that it stays on top for the
                // pointer.
                let fold = if folded {
                    open_button.zip(places.open)
                } else {
                    close_button.zip(places.close)
                }
                .or(title_button.zip(places.title));
                if let Some((template, place)) = fold
                    && let Some(node) = copy(tree, template, [place.at[0], y + place.at[1]])
                {
                    self.nqp.quests.tracker_rows.push(node);
                    self.nqp.quests.tracker_buttons.insert(node, quest);
                }
                // NQP-049A: `btn_line_quest` over an active quest's title, at the end of the fold button's template.
                if !ready && let (Some(template), Some(place)) = (quest_button, places.quest) {
                    let x = fold.map_or(place.at[0], |(_, fold)| fold.at[0] + fold.size[0]);
                    if let Some(node) = copy(tree, template, [x, y + place.at[1]]) {
                        self.nqp.quests.tracker_rows.push(node);
                        self.nqp.quests.tracker_titles.insert(node, quest);
                    }
                }
                y += pitch;
                for text_value in lines {
                    let colour = if ready { colours[3] } else { colours[2] };
                    if let Some(node) = line(tree, y, text_value, colour) {
                        self.nqp.quests.tracker_rows.push(node);
                    }
                    y += pitch;
                }
            }
            let list_top = tree.node(parent).map(|node| node.rect[1]);
            let list_end = list_top.map(|top| top.saturating_add(scale.pixels(y)));
            let top = if minimized {
                bar_title
                    .and_then(|node| tree.node(node))
                    .map(|node| node.rect[3])
            } else {
                list_end
            };
            if let Some(end) = top {
                if let Some(middle) = middle
                    && let Some([l, t, r, _]) = tree.node(middle).map(|node| node.rect)
                {
                    cs_ui::controls::image::set_rect(tree, middle, [l, t, r, end.max(t)]);
                    tree.set_hidden(middle, minimized || end <= t);
                }
                if let Some(bottom) = bottom
                    && let Some([l, t, r, b]) = tree.node(bottom).map(|node| node.rect)
                {
                    let tail = end.saturating_add(b - t);
                    cs_ui::controls::image::set_rect(tree, bottom, [l, end, r, tail]);
                    tracker_end = Some(tail);
                }
            }
            // NQP-049A: `bar_page` is moved to the end of the list each time the rows change.
            let mut page_end = None;
            if let Some((bar, holder, [x, list_y])) = places.bar {
                tree.move_subtree(bar, holder, [x, list_y + y]);
                page_end = tree.node(bar).map(|node| node.rect[3]);
            }
            // NQP-049A: `img_back` reaches from the list's top to the end of `bar_page`, or of the list without
            // one; `btn_back` hides it, and so does `btn_mini` until `btn_max` (Q-2548).
            let mut back_end = None;
            if let Some(back) = back
                && let Some(list_top) = list_top
                && let Some(end) = page_end.or(list_end)
                && let Some([l, _, r, _]) = tree.node(back).map(|node| node.rect)
            {
                cs_ui::controls::image::set_rect(tree, back, [l, list_top, r, end.max(list_top)]);
                let hidden = minimized || self.nqp.quests.tracker_back_hidden;
                tree.set_hidden(back, hidden);
                back_end = (!hidden).then_some(end);
            }
            if !minimized {
                tracker_end = tracker_end.max(page_end).max(back_end);
            }
        }
        if let Some(end) = tracker_end
            && let Some(window) = self.ui.windows.window(id)
        {
            let [l, t, r, _] = window.rect();
            self.ui.windows.set_region(id, [l, t, r, end.max(t)]);
        }
        self.ui.windows.show_managed(id);
        if let Some(window) = self.ui.windows.window(id) {
            let [l, t, r, b] = window.rect();
            // The layout root's height, placed at the window's scale, whatever the current height (Q-1799).
            let height = window
                .tree
                .root()
                .and_then(|root| window.tree.layout_rect(root))
                .map_or(b - t, |[_, top, _, bottom]| bottom - top);
            let [w, h] = self.ui.windows.viewport().map(|value| value as i32);
            self.ui.windows.move_to(id, [w - (r - l), (h - height) / 4]);
        }
    }
}

/// NQP-049, NQP-049A: a tracker template's place: its origin relative to the list's x and the title row's top, and
/// its authored size.
#[derive(Clone, Copy, Debug)]
struct TrackerPlace {
    at: [i32; 2],
    size: [i32; 2],
}

/// The places of the tracker's templates (NQP-049, NQP-049A).
struct TrackerPlaces {
    text: TrackerPlace,
    title: Option<TrackerPlace>,
    open: Option<TrackerPlace>,
    close: Option<TrackerPlace>,
    quest: Option<TrackerPlace>,
    /// `bar_page`, its parent, and its position relative to that parent at the list's top.
    bar: Option<(NodeId, NodeId, [i32; 2])>,
}

fn tabs_name(front: &FrontRuntime) -> Option<&str> {
    Some(
        front
            .content
            .profile
            .front_data()
            .helper
            .tabs
            .get(front.nqp.quests.tab)?
            .name
            .as_str(),
    )
}

fn default_text_spec() -> cs_formats::layout::Text {
    cs_formats::layout::Text {
        font: cs_formats::layout::Font {
            role: "ui".into(),
            size: 12.0,
            bold: false,
            italic: false,
        },
        colour: 0xffff_ffff,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

/// The registry name of the layout whose toggle `btn_check` is copied into each quest row (NQP-048, Q-1807).
const CHECK_TEMPLATE: &str = "check_button";
/// UIS-039's indent per tree level.
const TREE_INDENT: i32 = 20;
/// The row pitch's floor without a tree template button (Q-1807: the template's buttons are 23 px tall).
const MIN_PITCH: i32 = 23;
/// Where the tree template's "−" button (the one shown while its node is expanded) takes its normal picture in
/// the helper's button sheet: the top-left texel of either cell (Q-1807).
const EXPANDED_PICTURE_CELLS: [[i32; 2]; 2] = [[188, 460], [262, 484]];

/// What NQP-048 copies into the quest list's rows (Q-1807).
#[derive(Debug, Default)]
struct RowParts {
    /// The tree template's buttons for a heading: the expanded one (role 1, shown while expanded), then the
    /// collapsed one (role 0).
    heading: Vec<LayoutNode>,
    /// The rows' minimum pitch before the item gap.
    min_pitch: i32,
    /// The `txt_default` template's width: a row's text item.
    item_width: Option<i32>,
    /// The `txt_default` template's size: each row's text label, in which its text draws by the template's
    /// alignment (Q-2190).
    item_size: Option<[i32; 2]>,
    tree_width: i32,
    /// The `check_button` layout's `btn_check`.
    check: Option<LayoutNode>,
}

impl RowParts {
    /// A quest row's track box: `btn_check`, right-aligned to the row's text item and top-aligned to the row. The
    /// tree places it relative to the row's text, which starts `indent` px right of the tree. Without a
    /// `txt_default` the text item reaches the tree's right edge.
    fn track_box(&self, indent: i32) -> Option<LayoutNode> {
        let mut check = self.check.clone()?;
        let [l, t, r, b] = check.rect;
        let right = self.item_width.unwrap_or(self.tree_width - indent);
        check.rect = [right - (r - l), 0, right, b - t];
        // A row-local name: the guide tab has its own `btn_check`.
        check.id = "track".into();
        check.hidden = false;
        Some(check)
    }
}

/// The buttons of tree `tree_id`'s template for a heading row (Q-1807): the expanded one first with role 1, then
/// the collapsed one with role 0, from the window's authored layout `root`, as the live template node goes with the
/// tree's rows. The tree's first tree node is its template (UIS-039), holding the expanded and collapsed buttons.
pub(in crate::front) fn tree_heading_buttons(
    tree: &cs_ui::tree::UiTree,
    root: &LayoutNode,
    tree_id: NodeId,
) -> Vec<LayoutNode> {
    layout_node(tree, root, tree_id)
        .and_then(|tree| {
            tree.children
                .iter()
                .find(|child| matches!(child.kind, NodeKind::TreeNode))
        })
        .map(heading_buttons)
        .unwrap_or_default()
}

/// The rows' minimum pitch before the item gap (Q-1807): the heading buttons' height, else 23 px.
pub(in crate::front) fn heading_min_pitch(heading: &[LayoutNode]) -> i32 {
    heading
        .first()
        .map_or(MIN_PITCH, |button| button.rect[3] - button.rect[1])
}

/// The tree template's buttons for a heading row, the expanded one first with role 1 and the collapsed one with
/// role 0, as the tree shows a node's role-1 button while it is expanded (UIS-039).
///
/// The expanded one is the button whose normal picture (its role-0 image) starts at one of
/// [EXPANDED_PICTURE_CELLS]. When no single button matches (both or neither, as in a layout with other pictures),
/// the template's own roles stand: role 1 is the button shown while expanded, else the first button is.
fn heading_buttons(template: &LayoutNode) -> Vec<LayoutNode> {
    let buttons: Vec<&LayoutNode> = template
        .children
        .iter()
        .filter(|child| matches!(child.kind, NodeKind::Button { .. }))
        .collect();
    let matching: Vec<usize> = buttons
        .iter()
        .enumerate()
        .filter(|(_, button)| picture_cell(button).is_some_and(|cell| EXPANDED_PICTURE_CELLS.contains(&cell)))
        .map(|(index, _)| index)
        .collect();
    let Some(expanded) = (match matching[..] {
        [index] => Some(index),
        _ => buttons
            .iter()
            .position(|button| button.role == 1)
            .or((!buttons.is_empty()).then_some(0)),
    }) else {
        return Vec::new();
    };
    let collapsed = (0..buttons.len()).find(|&index| index != expanded);
    [(Some(expanded), 1), (collapsed, 0)]
        .into_iter()
        .filter_map(|(index, role)| {
            let mut button = buttons.get(index?).copied()?.clone();
            let [l, t, r, b] = button.rect;
            button.rect = [0, 0, r - l, b - t];
            button.role = role;
            button.hidden = false;
            Some(button)
        })
        .collect()
}

/// The top-left texel of a button's normal picture (its role-0 image; layout UVs are texels, LAY-022).
fn picture_cell(button: &LayoutNode) -> Option<[i32; 2]> {
    button.children.iter().find_map(|child| match child.kind {
        NodeKind::Image { uv: [u, v, ..], .. } if child.role == 0 => {
            Some([u.round() as i32, v.round() as i32])
        }
        _ => None,
    })
}

/// A live control's authored layout node: the path of control IDs from the window root (the last of duplicates).
fn layout_node<'a>(tree: &cs_ui::tree::UiTree, root: &'a LayoutNode, node: NodeId) -> Option<&'a LayoutNode> {
    let mut path = Vec::new();
    let mut at = tree.node(node)?;
    while let Some(parent) = at.parent() {
        path.push(at.control_id.as_str());
        at = tree.node(parent)?;
    }
    let mut layout = root;
    for id in path.into_iter().rev() {
        layout = layout.children.iter().rev().find(|child| child.id == id)?;
    }
    Some(layout)
}

fn append_journal_row(
    tree: &mut cs_ui::tree::UiTree,
    parent: NodeId,
    default: &cs_formats::layout::Text,
    size: Option<[i32; 2]>,
    label: &str,
) -> Option<NodeId> {
    let row = tree.append_layout(parent, &layout("quest_row", NodeKind::TreeNode, [0; 4]))?;
    let [w, h] = size.unwrap_or_default();
    let text = tree.append_layout(
        row,
        &layout("quest_title", NodeKind::Text(default.clone()), [0, 0, w, h]),
    )?;
    tree.node_mut(text)?.text = Some(label.to_owned());
    Some(row)
}

/// A placed control's authored origin from its window's layout, the sum of its parent-relative layout rectangles.
fn layout_origin(
    tree: &cs_ui::tree::UiTree,
    root: &cs_formats::layout::LayoutNode,
    node: NodeId,
) -> Option<[i32; 2]> {
    let mut path = Vec::new();
    let mut at = tree.node(node)?;
    while let Some(parent) = at.parent() {
        path.push(at.control_id.as_str());
        at = tree.node(parent)?;
    }
    let mut layout = root;
    let mut origin = [0, 0];
    for id in path.into_iter().rev() {
        layout = layout.children.iter().rev().find(|child| child.id == id)?;
        origin = [origin[0] + layout.rect[0], origin[1] + layout.rect[1]];
    }
    Some(origin)
}

fn tracker_title(title: &str, bytes: usize, suffix: &str) -> String {
    if title.len() <= bytes {
        format!("{title}  {suffix}")
    } else {
        let end = title.ceil_char_boundary(bytes);
        let spacing = if end == bytes { "... " } else { "..." };
        format!("{}{spacing}{suffix}", &title[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // NQP-048 (Q-1565): the tab's talk is personalised like the other quest texts.
    fn nqp_048_journal_talk_is_personalised() {
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "[nqp.helper]\ntabs=[{tab='story',groups=[],talk=[{nation=2,text='fx.other',portrait=0},{nation=1,text='fx.talk',portrait=0}]}]",
            &[],
            &[(
                JOURNAL,
                "[[root.children]]\nid='txt_talk'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,0,200,20]\n",
            )],
            "'fx.talk'='Welcome, {self} of {top_clan}.'\n'fx.other'='Other'\n",
        );
        front.nqp.top_clans.insert(1, "Fixtures".into());
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.nqp.quests.journal = Some(window);
        front.draw_nqp_tabs(false);
        let talk = front.nqp_control(JOURNAL, "txt_talk").unwrap();
        let text = front
            .ui
            .windows
            .window(window)
            .unwrap()
            .tree
            .node(talk)
            .unwrap()
            .text
            .clone();
        assert_eq!(text.as_deref(), Some("Welcome, Player of Fixtures."));
    }

    /// UIS-030A (#234), HLP-012: the shown tab's button (a toggle, as a layout may author it) is checked and drawn
    /// pressed and the other cleared; a cleared one under the pointer draws hover, also when the tabs are drawn again
    /// with the pointer still on it; the other tab shown, the pressed look moves to it.
    #[test]
    fn uis_030a_234_journal_tabs_take_their_look_from_the_checked_state() {
        use cs_ui::{UiBehaviour, controls::ControlState, tree::ButtonVisual};
        let tab = |id: &str, rect: &str| {
            format!("[[root.children]]\nid='{id}'\nkind='button'\nmode='toggle'\nrect={rect}\n")
        };
        let layout = format!(
            "{}{}",
            tab("btn_tab_quests", "[0,0,60,20]"),
            tab("btn_tab_story", "[70,0,130,20]")
        );
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "[nqp.helper]\ntabs=[{tab='quests',groups=[]},{tab='story',groups=[]}]",
            &[],
            &[(JOURNAL, layout.as_str())],
            "",
        );
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.ui.windows.show(window, false);
        front.nqp.quests.journal = Some(window);
        front.nqp.quests.tab = 0;
        front.draw_nqp_tabs(true);
        let look = |front: &FrontRuntime, path: &str| {
            let tree = &front.ui.windows.window(window).unwrap().tree;
            let node = tree.node(tree.find([path]).unwrap()).unwrap();
            let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
            (node.button_visual, checked)
        };
        let down = (ButtonVisual::Pressed, true);
        assert_eq!(look(&front, "btn_tab_quests"), down);
        assert_eq!(look(&front, "btn_tab_story"), (ButtonVisual::Normal, false));
        // The button's own pass with the pointer on the cleared tab.
        let tree = &mut front.ui.windows.window_mut(window).unwrap().tree;
        let story = tree.find(["btn_tab_story"]).unwrap();
        let mut frame = UiFrame::default();
        frame.input.cursor = Some(cs_ui::input::CursorPosition { x: 100.0, y: 10.0 });
        front.controls.begin_frame(&frame.input, 0.0);
        front.controls.mouse(tree, story, &frame.input, &mut frame.events);
        let hover = (ButtonVisual::Hover, false);
        assert_eq!(look(&front, "btn_tab_story"), hover);
        front.draw_nqp_tabs(true);
        assert_eq!(look(&front, "btn_tab_story"), hover, "drawn again");
        assert_eq!(look(&front, "btn_tab_quests"), down, "drawn again");
        front.nqp.quests.tab = 1;
        front.draw_nqp_tabs(true);
        assert_eq!(look(&front, "btn_tab_story"), down, "the other tab");
        assert_eq!(
            look(&front, "btn_tab_quests"),
            (ButtonVisual::Normal, false),
            "the other tab"
        );
    }

    #[test] // NQP-048: `txt_default` is the quest tab's hidden text; only the rows copied from it are drawn.
    fn nqp_048_journal_row_template_stays_hidden() {
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "",
            &[("quests", "[[row]]\nid=1\ntitle='fx.one'\nlist='shown'")],
            &[(
                JOURNAL,
                "[[root.children]]\nid='txt_default'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,0,200,20]\n\
                 [[root.children]]\nid='tree_list'\nkind='tree'\nrect=[0,20,200,200]\n",
            )],
            "'fx.one'='One'\n",
        );
        front.settings.store.login_ok(1).unwrap();
        front.settings.store.select_character(1, 1).unwrap();
        let record = crate::session::npc::QuestRecord {
            quest: 1,
            status: QuestStatus::Active,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        };
        assert!(front.nqp.quests.records.list(0, 1, &[record]));
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.nqp.quests.journal = Some(window);
        front.draw_nqp_journal();
        let template = front.nqp_control(JOURNAL, "txt_default").unwrap();
        let tree = &front.ui.windows.window(window).unwrap().tree;
        assert!(tree.node(template).unwrap().hidden);
        assert_eq!(
            front
                .nqp
                .quests
                .journal_rows
                .values()
                .copied()
                .collect::<Vec<_>>(),
            [1]
        );
        let row = *front.nqp.quests.journal_rows.keys().next().unwrap();
        assert!(!tree.node(row).unwrap().hidden);
    }

    #[test] // NQP-048: each tab carries its own `txt_default`; the quest tab's (beside `tree_list`) is the row template,
    // also when a later tab's would be found first by name.
    fn nqp_048_row_template_is_the_quest_tabs_own_text() {
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "",
            &[("quests", "[[row]]\nid=1\ntitle='fx.one'\nlist='shown'")],
            &[(
                JOURNAL,
                "[[root.children]]\nid='group_questlist'\nkind='static'\nrect=[0,40,200,240]\n\
                 [[root.children.children]]\nid='txt_default'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,40,200,60]\n\
                 [[root.children.children]]\nid='tree_list'\nkind='tree'\nrect=[0,60,200,240]\n\
                 [[root.children]]\nid='group_other'\nkind='static'\nrect=[0,0,200,40]\n\
                 [[root.children.children]]\nid='txt_default'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,0,200,20]\n",
            )],
            "'fx.one'='One'\n",
        );
        front.settings.store.login_ok(1).unwrap();
        front.settings.store.select_character(1, 1).unwrap();
        let record = crate::session::npc::QuestRecord {
            quest: 1,
            status: QuestStatus::Active,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        };
        assert!(front.nqp.quests.records.list(0, 1, &[record]));
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.nqp.quests.journal = Some(window);
        front.draw_nqp_journal();
        let tree = &front.ui.windows.window(window).unwrap().tree;
        let other = tree.find(["group_other", "txt_default"]).unwrap();
        let quests = tree.find(["group_questlist", "txt_default"]).unwrap();
        assert!(
            tree.node(quests).unwrap().hidden,
            "the quest tab's template is hidden"
        );
        assert!(
            !tree.node(other).unwrap().hidden,
            "another tab's text is left alone"
        );
        let row = *front.nqp.quests.journal_rows.keys().next().unwrap();
        assert!(!tree.node(row).unwrap().hidden);
    }

    #[test] // NQP-048 (Q-1565): the guide's page and level lines fill `:int` slots with numbers (STR-010).
    fn nqp_048_guide_page_and_level_fill_int_slots() {
        let children: String = ["text_page", "text_lvexp_0", "text_lvexp_1"]
            .iter()
            .enumerate()
            .map(|(index, id)| {
                format!(
                    "[[root.children]]\nid='{id}'\nkind='text'\nfont={{role='ui',size=12}}\nrect=[0,{},200,{}]\n",
                    index * 20,
                    index * 20 + 20
                )
            })
            .collect();
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "[nqp.guide]\nper_page=2",
            &[
                (
                    "quests",
                    "[[row]]\nid=1\ntitle='fx.one'\nlevel_min=12\nexperience_min=250\n\
                     [[row]]\nid=2\ntitle='fx.two'\nlevel_min=40\nexperience_min=5\n\
                     [[row]]\nid=3\ntitle='fx.three'\nlevel_min=3",
                ),
                ("levels", "[[row]]\nlevel=12\nexperience=1000"),
            ],
            &[(JOURNAL, &children)],
            "",
        );
        {
            use cs_formats::strings;
            let source = "'quests.guide.page'='{page:int} / {pages:int}'\n\
                          'quests.guide.level'='Lv:{level:int}  Exp:{percent:int}%'\n";
            let parsed = strings::parse_source("en", "quests", source.as_bytes()).unwrap();
            let mut catalog = strings::Catalog::new("en").unwrap();
            catalog
                .insert("strings/en/quests.csstr", strings::write(&parsed).unwrap())
                .unwrap();
            front.content.strings = std::sync::Arc::new(catalog);
            front.options.language = "en".into();
        }
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.nqp.quests.journal = Some(window);
        front.nqp.quests.guide = vec![1, 2, 3];
        front.nqp.quests.guide_page = 0;
        front.draw_nqp_guide();
        let text = |front: &FrontRuntime, role: &str| {
            let node = front.nqp_control(JOURNAL, role).unwrap();
            front
                .ui
                .windows
                .window(window)
                .unwrap()
                .tree
                .node(node)
                .unwrap()
                .text
                .clone()
                .unwrap_or_default()
        };
        assert_eq!(text(&front, "text_page"), "1 / 2");
        assert_eq!(text(&front, "text_lvexp_0"), "Lv:12  Exp:25%");
        // Without a `levels` row the percent shows nothing.
        assert_eq!(text(&front, "text_lvexp_1"), "Lv:40  Exp:%");
    }

    /// REF-020A (Q-1793, NQP-049): a replay start's tracker tracks the listed quests, keeps them in the character
    /// setting `quests.tracked` as a player's tracking does, shows them with the count, and `minimized` leaves the tracker as its `btn_mini` does: the
    /// bar alone, the list hidden.
    #[test]
    fn q1793_replay_tracker_restores_the_quests_and_minimizes_as_btn_mini() {
        let layout = "[[root.children]]\nid='bar_title'\nkind='window'\nrect=[0,0,300,20]\n\
                      [[root.children]]\nid='str_title'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,0,40,20]\n\
                      [[root.children]]\nid='btn_mini'\nkind='button'\nrect=[260,0,280,20]\n\
                      [[root.children]]\nid='btn_max'\nkind='button'\nrect=[280,0,300,20]\n\
                      [[root.children]]\nid='bar_list'\nkind='window'\nrect=[0,20,300,200]\n\
                      [[root.children.children]]\nid='txt_line'\nkind='text'\nfont={role='ui',size=12}\n\
                      rect=[0,0,300,20]\n\
                      [[root.children.children]]\nid='btn_line_title'\nkind='button'\nrect=[0,0,300,20]\n";
        let tracker = |replay: Option<(&[u32], bool)>| {
            let (mut front, _) = super::super::super::helper_tests::front_with(
                "",
                "",
                &[(
                    "quests",
                    "[[row]]\nid=1\ntitle='fx.one'\n[[row]]\nid=2\ntitle='fx.two'\n[[row]]\nid=3\ntitle='fx.three'",
                )],
                &[(TRACKER, layout)],
                "'fx.one'='One'\n'fx.two'='Two'\n'fx.three'='Three'\n",
            );
            front.settings.store.login_ok(1).unwrap();
            front.settings.store.select_character(1, 1).unwrap();
            assert!(front.settings.store.character_ready());
            let records = [
                (1, QuestStatus::Active),
                (2, QuestStatus::Ready),
                (3, QuestStatus::Active),
            ]
            .map(|(quest, status)| crate::session::npc::QuestRecord {
                quest,
                status,
                step: 1,
                variant: 0,
                counters: vec![],
                completions: 0,
                completed_at: None,
            });
            assert!(front.nqp.quests.records.list(0, 1, &records));
            front.ui.windows.create(TRACKER, 1).unwrap();
            match replay {
                Some((quests, minimized)) => front.restore_replay_tracker(quests, minimized),
                None => {
                    // A player tracks quests 3 and 1, then presses `btn_mini`.
                    front.toggle_nqp_track(3);
                    front.toggle_nqp_track(1);
                    let mut frame = UiFrame::default();
                    frame.events.push(UiEvent::Click {
                        node: front.nqp_control(TRACKER, "btn_mini").unwrap(),
                    });
                    front.nqp_tracker_input(&frame);
                }
            }
            front
        };
        let state = |front: &FrontRuntime| {
            let window = front.nqp_window(TRACKER).unwrap();
            let window = front.ui.windows.window(window).unwrap();
            let hidden = ["bar_list", "btn_mini", "btn_max"].map(|role| {
                let node = front.nqp_control(TRACKER, role).unwrap();
                window.tree.node(node).unwrap().hidden
            });
            let title = window
                .tree
                .node(front.nqp_control(TRACKER, "str_title").unwrap())
                .unwrap()
                .text
                .clone();
            let saved = front
                .settings
                .store
                .effective("quests.tracked")
                .map(|setting| setting.value.clone());
            (window.visible(), title, hidden, saved)
        };
        let saved = |quests: [i64; 2]| Some(toml::Value::Array(quests.map(toml::Value::Integer).to_vec()));

        let front = tracker(Some((&[2, 1], false)));
        assert_eq!(front.nqp.quests.tracked, [2, 1]);
        // They start folded (Q-1799).
        assert_eq!(front.nqp.quests.folded, [1, 2].into());
        assert_eq!(
            front
                .nqp
                .quests
                .tracker_buttons
                .values()
                .copied()
                .collect::<BTreeSet<_>>(),
            [1, 2].into()
        );
        assert_eq!(
            state(&front),
            (true, Some("2".into()), [false, false, true], saved([2, 1]))
        );

        let front = tracker(Some((&[3, 1], true)));
        let minimized = state(&front);
        assert_eq!(
            minimized,
            (true, Some("2".into()), [true, true, false], saved([3, 1]))
        );
        assert_eq!(minimized, state(&tracker(None)), "as btn_mini leaves it");
    }

    /// NQP-049 (Q-1799): a tracker shaped as converted layouts are: a 219 × 49 root, a title group over a list
    /// group, a text template at x 24 and a fold button template at x 8 holding images only.
    const Q1799_TRACKER: &str = "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,219,49]\n\
        [[root.children]]\nid='bar_title'\nkind='window'\nrect=[0,0,219,21]\n\
        [[root.children.children]]\nid='str_title'\nkind='text'\nfont={role='ui',size=12}\nrect=[20,4,120,17]\n\
        [[root.children.children]]\nid='btn_mini'\nkind='button'\nrect=[180,4,193,17]\n\
        [[root.children.children]]\nid='btn_max'\nkind='button'\nrect=[180,4,193,17]\n\
        [[root.children.children]]\nid='btn_close'\nkind='button'\nrect=[200,4,213,17]\n\
        [[root.children]]\nid='bar_list'\nkind='window'\nrect=[0,21,219,49]\n\
        [[root.children.children]]\nid='img_middle'\nkind='image'\ntexture='ui/middle.ktx2'\nrect=[0,0,219,20]\n\
        [[root.children.children]]\nid='img_bottom'\nkind='image'\ntexture='ui/bottom.ktx2'\nrect=[0,20,219,28]\n\
        [[root.children.children]]\nid='txt_line'\nkind='text'\nfont={role='ui',size=12}\nrect=[24,0,214,14]\n\
        [[root.children.children]]\nid='btn_line_title'\nkind='button'\nrect=[8,1,21,14]\n\
        [[root.children.children.children]]\nid='img_fold'\nkind='image'\ntexture='ui/fold.ktx2'\nrect=[0,0,13,13]\n";

    const Q1799_COLOURS: [u32; 4] = [0xff10_2030, 0xff40_5060, 0xff70_8090, 0xffa0_b0c0];

    /// A world runtime at a 1024 × 768 viewport and the given UI scale, with quest 1 active (two progress rows)
    /// and quest 2 ready, the character's settings ready and the tracker created.
    fn q1799_front(scale: f64) -> FrontRuntime {
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "[nqp.tracker]\ncolours={title=0xff102030,title_ready=0xff405060,line=0xff708090,line_ready=0xffa0b0c0}",
            &[(
                "quests",
                "[[row]]\nid=1\ntitle='fx.one'\n[[row]]\nid=2\ntitle='fx.two'",
            )],
            &[(TRACKER, "")],
            "'fx.one'='One'\n'fx.two'='Two'\n",
        );
        front.ui.windows.insert_layout(
            format!("ui/{TRACKER}.cslayout"),
            cs_formats::layout::read(Q1799_TRACKER.as_bytes()).unwrap(),
        );
        front
            .ui
            .windows
            .resize([1024, 768], cs_ui::placement::UiScale::resolve(Some(scale), 1.0));
        front.settings.store.login_ok(1).unwrap();
        front.settings.store.select_character(1, 1).unwrap();
        let records = [(1, QuestStatus::Active), (2, QuestStatus::Ready)].map(|(quest, status)| {
            crate::session::npc::QuestRecord {
                quest,
                status,
                step: 1,
                variant: 0,
                counters: vec![],
                completions: 0,
                completed_at: None,
            }
        });
        assert!(front.nqp.quests.records.list(0, 1, &records));
        front.ui.windows.create(TRACKER, 1).unwrap();
        front
    }

    fn q1799_progress(front: &mut FrontRuntime) {
        let row = |name: &str| Requirement {
            name: name.into(),
            source: None,
            asset: None,
            display_item: None,
            count: 5,
            done: 2,
            kill_name: None,
            money: false,
        };
        front
            .nqp
            .quests
            .progress
            .insert(1, vec![row("Pelt"), row("Fang")]);
    }

    /// A live tracker copy: (node, text, placed rect, text colour, is a fold button).
    type Q1799Row = (NodeId, Option<String>, [i32; 4], Option<u32>, bool);

    /// The tracker's live copies in order.
    fn q1799_rows(front: &FrontRuntime) -> Vec<Q1799Row> {
        let window = front
            .ui
            .windows
            .window(front.nqp_window(TRACKER).unwrap())
            .unwrap();
        front
            .nqp
            .quests
            .tracker_rows
            .iter()
            .map(|&id| {
                let node = window.tree.node(id).unwrap();
                let colour = match &node.kind {
                    NodeKind::Text(spec) => Some(spec.colour),
                    _ => None,
                };
                let button = front.nqp.quests.tracker_buttons.contains_key(&id);
                (id, node.text.clone(), node.rect, colour, button)
            })
            .collect()
    }

    fn q1799_click(front: &mut FrontRuntime, node: NodeId) {
        let mut frame = UiFrame::default();
        frame.events.push(UiEvent::Click { node });
        front.nqp_tracker_input(&frame);
    }

    /// NQP-049 (Q-1799): the title is a text template copy in the title colour at the text template's x, the
    /// fold button copy sits on its row at the button template's x, and the progress lines are text template copies
    /// at the text template's x shown only once the fold button unfolds the quest; a ready quest's title takes
    /// `title_ready`. At UI scale 1 and 1.5.
    #[test]
    fn q1799_tracker_title_is_a_text_line_beside_its_fold_button() {
        for scale in [1.0, 1.5] {
            let mut front = q1799_front(scale);
            q1799_progress(&mut front);
            front.toggle_nqp_track(1);
            let window = front
                .ui
                .windows
                .window(front.nqp_window(TRACKER).unwrap())
                .unwrap();
            let ui_scale = window.tree.scale();
            let [left, ..] = window.rect();
            let rect = |role: &str| {
                let node = front.nqp_control(TRACKER, role).unwrap();
                window.tree.node(node).unwrap().rect
            };
            let [text, button] = [rect("txt_line"), rect("btn_line_title")];
            let rows = q1799_rows(&front);
            assert_eq!(rows.len(), 2, "folded: the title and its fold button, {scale}");
            let (_, title, title_rect, colour, is_button) = &rows[0];
            assert!(!is_button);
            assert!(
                title.as_deref().is_some_and(|title| title.starts_with("One  ")),
                "{title:?}"
            );
            assert_eq!(*colour, Some(Q1799_COLOURS[0]));
            assert_eq!(
                title_rect[0] - left,
                ui_scale.pixels(24),
                "the text template's x, {scale}"
            );
            assert_eq!(
                title_rect[..2],
                text[..2],
                "the first row is the template's own place"
            );
            let (fold, label, fold_rect, _, is_button) = rows[1].clone();
            assert!(is_button && label.is_none());
            assert_eq!(
                fold_rect[0] - left,
                ui_scale.pixels(8),
                "the button template's x, {scale}"
            );
            assert_eq!(
                fold_rect, button,
                "on the title's row, as its template sits in the row"
            );
            let image = window.tree.node(fold).unwrap().children()[0];
            assert!(matches!(
                window.tree.node(image).unwrap().kind,
                NodeKind::Image { .. }
            ));

            // The fold button unfolds the quest: its progress lines follow at the text template's x.
            q1799_click(&mut front, fold);
            let rows = q1799_rows(&front);
            assert_eq!(rows.len(), 4, "unfolded, {scale}");
            let title_top = rows[0].2[1];
            let mut top = title_top;
            for ((_, line, rect, colour, is_button), name) in rows[2..].iter().zip(["Pelt", "Fang"]) {
                assert!(!is_button);
                assert!(
                    line.as_deref().is_some_and(|line| line.contains(name)),
                    "{line:?}"
                );
                assert_eq!(*colour, Some(Q1799_COLOURS[2]));
                assert_eq!(rect[0] - left, ui_scale.pixels(24), "{scale}");
                assert!(rect[1] > top);
                top = rect[1];
            }
            // It folds again.
            let fold = rows[1].0;
            q1799_click(&mut front, fold);
            assert_eq!(q1799_rows(&front).len(), 2);

            // A ready quest's title takes `title_ready`, and it starts folded too.
            front.toggle_nqp_track(2);
            let rows = q1799_rows(&front);
            assert_eq!(rows.len(), 4);
            assert!(
                rows[2]
                    .1
                    .as_deref()
                    .is_some_and(|title| title.starts_with("Two  "))
            );
            assert_eq!(rows[2].3, Some(Q1799_COLOURS[1]));
            assert!(rows[3].4);
            assert_eq!(front.nqp.quests.folded, [1, 2].into());
        }
    }

    /// NQP-049 (Q-1799): quests restored from the character setting `quests.tracked`, and a replay start's
    /// tracker, start folded; their fold buttons still unfold them.
    #[test]
    fn q1799_restored_quests_start_folded() {
        let mut front = q1799_front(1.0);
        front
            .settings
            .store
            .commit(
                "quests.tracked",
                toml::Value::Array(vec![toml::Value::Integer(1)]),
            )
            .unwrap();
        front.settings.store.poll();
        front.refresh_nqp_records(None, false);
        assert_eq!(front.nqp.quests.tracked, [1]);
        q1799_progress(&mut front);
        front.draw_nqp_tracker();
        assert_eq!(front.nqp.quests.folded, [1].into());
        let rows = q1799_rows(&front);
        assert_eq!(rows.len(), 2, "folded after the restore");
        q1799_click(&mut front, rows[1].0);
        assert_eq!(q1799_rows(&front).len(), 4, "unfolded by its button");

        let mut front = q1799_front(1.0);
        q1799_progress(&mut front);
        front.restore_replay_tracker(&[1, 2], false);
        assert_eq!(front.nqp.quests.folded, [1, 2].into());
        let rows = q1799_rows(&front);
        assert_eq!(rows.len(), 4, "two titles and their fold buttons");
        q1799_click(&mut front, rows[1].0);
        assert_eq!(q1799_rows(&front).len(), 6, "quest 1 unfolded by its button");
    }

    /// NQP-049 (Q-1799): the tracker sits at the right edge, (viewport height - the layout root's height) / 4 from
    /// the top, minimized or not, whatever its current height; the root's height is placed at the UI scale.
    #[test]
    fn q1799_tracker_is_placed_by_the_layout_root_height() {
        for (scale, root) in [(1.0, 49), (1.5, 74)] {
            let mut front = q1799_front(scale);
            q1799_progress(&mut front);
            front.toggle_nqp_track(1);
            let fold = q1799_rows(&front)[1].0;
            q1799_click(&mut front, fold);
            let placed = |front: &FrontRuntime| {
                let window = front
                    .ui
                    .windows
                    .window(front.nqp_window(TRACKER).unwrap())
                    .unwrap();
                window.rect()
            };
            let open = placed(&front);
            assert_eq!(open[2], 1024, "the right edge, {scale}");
            assert_eq!(open[1], (768 - root) / 4, "unfolded, {scale}");
            assert_ne!(
                open[3] - open[1],
                root,
                "the current height differs from the root's"
            );
            let node = front.nqp_control(TRACKER, "btn_mini").unwrap();
            q1799_click(&mut front, node);
            assert!(front.nqp.quests.tracker_minimized);
            let minimized = placed(&front);
            assert_eq!(minimized[1], (768 - root) / 4, "minimized, {scale}");
            assert_eq!(minimized[2], 1024);
            assert_ne!(minimized[3] - minimized[1], open[3] - open[1]);
        }
    }

    /// The helper's quest tab for Q-1807: `txt_default` 200 px wide, `tree_list` at (10, 30) whose template node
    /// holds button `btn_a` (role 0, its normal picture at `a_cell`) and `btn_b` (role 1, at (0, 0)), a
    /// `check_button` layout whose `btn_check` (17 × 17, placed at (4, 6) in its window) has unticked and ticked
    /// pictures, quest 3 without a heading, and quests 1 and 2 under heading 1, all active.
    fn q1807_front(a_cell: [i32; 2], check: bool) -> (FrontRuntime, WindowId) {
        let picture = |path: &str, id: &str, role: u32, [u, v]: [i32; 2], size: i32| {
            format!(
                "[[{path}]]\nid='{id}'\nkind='image'\nrole={role}\nrect=[0,0,{size},{size}]\ntexture='ui/sheet.png'\n\
                 uv=[{u},{v},{},{}]\n",
                u + size,
                v + size
            )
        };
        let node = "root.children.children";
        let button = format!("{node}.children");
        let image = format!("{button}.children");
        let journal = format!(
            "[[root.children]]\nid='txt_default'\nkind='text'\nfont={{role='ui',size=12}}\nrect=[0,0,200,20]\n\
             [[root.children]]\nid='tree_list'\nkind='tree'\nrect=[10,30,310,230]\n\
             [[{node}]]\nid='node'\nkind='tree_node'\nrect=[0,0,0,0]\n\
             [[{button}]]\nid='btn_a'\nkind='button'\nrole=0\nrect=[0,0,23,23]\n{}\
             [[{button}]]\nid='btn_b'\nkind='button'\nrole=1\nrect=[0,0,23,23]\n{}",
            picture(&image, "normal", 0, a_cell, 23),
            picture(&image, "normal", 0, [0, 0], 23),
        );
        let check_button = format!(
            "[[root.children]]\nid='btn_check'\nkind='button'\nmode='toggle'\nrect=[4,6,21,23]\n{}{}",
            picture("root.children.children", "normal", 0, [100, 0], 17),
            picture("root.children.children", "pressed", 1, [120, 0], 17),
        );
        let mut windows = vec![(JOURNAL, journal.as_str()), (VIEWER, "")];
        if check {
            windows.push((CHECK_TEMPLATE, check_button.as_str()));
        }
        let (mut front, _) = super::super::super::helper_tests::front_with(
            "",
            "[nqp.helper]\ntabs=[{tab='quests',groups=[]}]\n[nqp.tracker]\nmax=1",
            &[
                (
                    "quests",
                    "[[row]]\nid=1\ntitle='fx.one'\nlist='shown'\nheading=1\n\
                     [[row]]\nid=2\ntitle='fx.two'\nlist='shown'\nheading=1\n\
                     [[row]]\nid=3\ntitle='fx.three'\nlist='shown'",
                ),
                ("quest_headings", "[[row]]\nid=1\ntitle='fx.head'\norder=1"),
                (
                    "quest_steps",
                    "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0\n\
                     [[row]]\nquest=3\nstep=1\nvariant=0",
                ),
            ],
            &windows,
            "'fx.one'='One'\n'fx.two'='Two'\n'fx.three'='Three'\n'fx.head'='Head'\n",
        );
        front.settings.store.login_ok(1).unwrap();
        front.settings.store.select_character(1, 1).unwrap();
        let records = [1, 2, 3].map(|quest| crate::session::npc::QuestRecord {
            quest,
            status: QuestStatus::Active,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        });
        assert!(front.nqp.quests.records.list(0, 1, &records));
        front.ui.windows.create(VIEWER, 1).unwrap();
        let window = front.ui.windows.create(JOURNAL, 1).unwrap();
        front.ui.windows.show(window, false);
        front.nqp.quests.journal = Some(window);
        front.nqp.quests.tab = 0;
        front.draw_nqp_journal();
        (front, window)
    }

    /// The quest list's rows as laid out, with the tree's placed rectangle.
    fn q1807_rows(
        front: &mut FrontRuntime,
        window: WindowId,
    ) -> (Vec<cs_ui::controls::tree::TreeRow>, [i32; 4]) {
        let id = front.nqp_control(JOURNAL, "tree_list").unwrap();
        let tree = &front.ui.windows.window(window).unwrap().tree;
        assert_eq!(tree.scale().factor(), 1.0);
        (front.controls.tree_rows(tree, id), tree.node(id).unwrap().rect)
    }

    /// The normal picture's top-left texel of a live button.
    fn q1807_cell(front: &FrontRuntime, window: WindowId, button: NodeId) -> Option<[f32; 2]> {
        let tree = &front.ui.windows.window(window).unwrap().tree;
        tree.node(button)?.children().iter().find_map(|&id| {
            let node = tree.node(id)?;
            match node.kind {
                NodeKind::Image { uv: [u, v, ..], .. } if node.role == 0 => Some([u, v]),
                _ => None,
            }
        })
    }

    /// Presses and releases the left button at a point over the quest list, then runs the journal's input on the
    /// events the tree gave.
    fn q1807_click(front: &mut FrontRuntime, window: WindowId, [x, y]: [i32; 2], double: bool) {
        use cs_ui::UiBehaviour;
        let id = front.nqp_control(JOURNAL, "tree_list").unwrap();
        let mut frame = UiFrame::default();
        frame.input.cursor = Some(cs_ui::input::CursorPosition {
            x: f64::from(x),
            y: f64::from(y),
        });
        for press in [true, false] {
            frame.input.left.press = press;
            frame.input.left.release = !press;
            frame.input.left.held = press;
            front.controls.begin_frame(&frame.input, 0.0);
            let tree = &mut front.ui.windows.window_mut(window).unwrap().tree;
            front.controls.mouse(tree, id, &frame.input, &mut frame.events);
        }
        frame.input.left.double = double;
        front.nqp_journal_input(&frame, None);
    }

    fn q1807_centre([l, t, r, b]: [i32; 4]) -> [i32; 2] {
        [(l + r) / 2, (t + b) / 2]
    }

    /// NQP-048 (Q-1807): rows step 26 px (max(23, the text's height) + the item gap 3); a heading row shows the
    /// tree template's expanded button at its left with its text 3 px right of it; quest rows under it are
    /// indented 20 px; each quest row's track box is a copy of `check_button`'s `btn_check`, 17 × 17, right-aligned
    /// to the row's text item (`txt_default`'s 200 px) and top-aligned to the row; headings have none. Q-2190: the
    /// root rows start the item gap (3 px) right of the tree.
    #[test]
    fn q1807_quest_rows_step_26_px_with_heading_button_indent_and_track_box() {
        let (mut front, window) = q1807_front([262, 484], true);
        let (rows, [l, t, ..]) = q1807_rows(&mut front, window);
        assert_eq!(rows.len(), 4);
        let quests: Vec<_> = rows
            .iter()
            .map(|row| front.nqp.quests.journal_rows.get(&row.node).copied())
            .collect();
        assert_eq!(quests, [Some(3), None, Some(1), Some(2)]);
        let tops: Vec<_> = rows.iter().map(|row| row.hit[1] - t).collect();
        assert_eq!(tops, [0, 26, 52, 78]);
        // The heading: the template's button at the row's left, text at its right + 3, no track box.
        let heading = &rows[1];
        let (button, rect) = heading.button.unwrap();
        assert_eq!(rect, [l + 3, t + 26, l + 26, t + 49]);
        assert_eq!(heading.text, [l + 29, t + 26]);
        assert!(heading.trailing.is_none());
        assert_eq!(q1807_cell(&front, window, button), Some([262.0, 484.0]));
        // Quest rows: no button of their own, text at the level indent, the box at the text item's right.
        for (row, indent) in [(&rows[0], 3), (&rows[2], 23), (&rows[3], 23)] {
            let top = row.hit[1];
            assert!(row.button.is_none());
            assert_eq!(row.text, [l + indent, top]);
            let (check, rect) = row.trailing.unwrap();
            assert_eq!(rect, [l + indent + 183, top, l + indent + 200, top + 17]);
            assert_eq!(
                front.nqp.quests.journal_checks.get(&check),
                front.nqp.quests.journal_rows.get(&row.node)
            );
            assert_eq!(q1807_cell(&front, window, check), Some([100.0, 0.0]));
        }
    }

    /// NQP-048 (Q-2190): each row's text label is `txt_default`'s size (200 × 20) and its text draws by the
    /// template's alignment in it (UIS-033): multi-line text at the row's top, single-line middle-aligned text
    /// (20 − the cell) ÷ 2 px lower, rounded down. The text item, the track box and the row's hit stay at the row's top.
    #[test]
    fn q2190_quest_row_text_draws_by_the_templates_alignment() {
        use cs_ui::text::TextMetrics;
        let (mut front, window) = q1807_front([262, 484], true);
        let (top, _) = q1807_rows(&mut front, window);
        for row in &top {
            assert_eq!(row.glyphs, row.text, "multi-line, top-left");
        }
        let (font, labels) = {
            let tree = &front.ui.windows.window(window).unwrap().tree;
            let row = top[0].node;
            let label = tree.node(row).unwrap().children()[0];
            let label = tree.node(label).unwrap();
            let [l, t, r, b] = label.rect;
            let NodeKind::Text(spec) = &label.kind else {
                panic!("a text label")
            };
            (spec.font.clone(), [r - l, b - t])
        };
        assert_eq!(labels, [200, 20]);
        let template = front.nqp_control(JOURNAL, "txt_default").unwrap();
        if let NodeKind::Text(spec) = &mut front
            .ui
            .windows
            .window_mut(window)
            .unwrap()
            .tree
            .node_mut(template)
            .unwrap()
            .kind
        {
            spec.single_line = true;
            spec.valign = cs_formats::layout::VerticalAlign::Middle;
        }
        front.draw_nqp_journal();
        let cell = front.controls.text_metrics().measure(&font, 1.0, "").line_height;
        let down = ((20.0 - cell) / 2.0).floor() as i32;
        let (middle, _) = q1807_rows(&mut front, window);
        assert_eq!(middle.len(), top.len());
        for (row, before) in middle.iter().zip(&top) {
            assert_eq!(row.text, before.text);
            assert_eq!(row.hit, before.hit);
            assert_eq!(
                row.trailing.map(|(_, rect)| rect),
                before.trailing.map(|(_, rect)| rect)
            );
            assert_eq!(row.glyphs, [row.text[0], row.text[1] + down], "cell {cell}");
        }
        assert_ne!(down, 0, "the test font's cell is shorter than 20 px");
    }

    /// NQP-048 (Q-1807): the expanded button is picked by its normal picture, not its role; when neither or both
    /// match, the template's role-1 button is the expanded one. Without a `check_button` layout rows get no box and
    /// still step 26 px.
    #[test]
    fn q1807_heading_button_is_the_expanded_picture_else_role_1() {
        for (cell, expected) in [([188, 460], [188.0, 460.0]), ([40, 40], [0.0, 0.0])] {
            let (mut front, window) = q1807_front(cell, false);
            let (rows, [_, t, ..]) = q1807_rows(&mut front, window);
            let tops: Vec<_> = rows.iter().map(|row| row.hit[1] - t).collect();
            assert_eq!(tops, [0, 26, 52, 78]);
            let (button, _) = rows[1].button.unwrap();
            assert_eq!(q1807_cell(&front, window, button), Some(expected), "{cell:?}");
            assert!(rows.iter().all(|row| row.trailing.is_none()));
            assert!(front.nqp.quests.journal_checks.is_empty());
        }
    }

    /// NQP-048, NQP-049 (Q-1807): a click on a quest row's box ticks it and tracks the quest; when the tracker is
    /// full a click leaves the box unticked; a double click on a quest row, off its box, opens its viewer.
    #[test]
    fn q1807_track_box_click_tracks_and_double_click_opens_the_viewer() {
        let (mut front, window) = q1807_front([262, 484], true);
        let ticked = |front: &FrontRuntime, quest: u32| {
            let tree = &front.ui.windows.window(window).unwrap().tree;
            let (&check, _) = front
                .nqp
                .quests
                .journal_checks
                .iter()
                .find(|(_, id)| **id == quest)
                .unwrap();
            matches!(&tree.node(check).unwrap().control, ControlState::Button(button) if button.checked())
        };
        assert!(!ticked(&front, 1));
        let (rows, _) = q1807_rows(&mut front, window);
        q1807_click(
            &mut front,
            window,
            q1807_centre(rows[2].trailing.unwrap().1),
            false,
        );
        assert_eq!(front.nqp.quests.tracked, [1]);
        assert!(ticked(&front, 1));
        // The tracker holds one quest: the second box's tick is undone.
        let (rows, _) = q1807_rows(&mut front, window);
        q1807_click(
            &mut front,
            window,
            q1807_centre(rows[3].trailing.unwrap().1),
            false,
        );
        assert_eq!(front.nqp.quests.tracked, [1]);
        assert!(!ticked(&front, 2));
        // A double click on the box does not open the viewer; on the row's text it does.
        let (rows, _) = q1807_rows(&mut front, window);
        q1807_click(
            &mut front,
            window,
            q1807_centre(rows[2].trailing.unwrap().1),
            true,
        );
        assert!(front.nqp.quests.viewer.is_none());
        assert_eq!(front.nqp.quests.tracked, [] as [u32; 0]);
        let (rows, _) = q1807_rows(&mut front, window);
        q1807_click(
            &mut front,
            window,
            [rows[3].text[0] + 5, rows[3].text[1] + 5],
            true,
        );
        assert_eq!(
            front.nqp.quests.viewer.as_ref().and_then(|viewer| viewer.quest),
            Some(2)
        );
    }
}
