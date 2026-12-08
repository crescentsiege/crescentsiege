//! Journal tabs, quest tree, guide and tracked quest rows.

use super::*;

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
            let level = self
                .player
                .as_ref()
                .map_or(1, |player| player.character.summary.level);
            self.nqp_set_text(JOURNAL, "edit_level", level.to_string());
            self.search_nqp_guide(level);
            let keep = std::mem::take(&mut self.nqp.quests.keep_journal_talk);
            self.draw_nqp_tabs(keep);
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
            self.draw_nqp_journal();
        }
        let tab = tabs_name(self);
        match tab {
            Some("quests") => {
                let tree = self.nqp_control(JOURNAL, "tree_list");
                if frame.input.left.double
                    && let Some(node) = tree.and_then(|id| self.ui.windows.window(window)?.tree.node(id))
                    && frame
                        .input
                        .cursor
                        .is_some_and(|point| cs_ui::placement::contains(node.rect, point))
                    && let ControlState::Tree(tree) = &node.control
                    && let Some(quest) = tree
                        .selected
                        .and_then(|row| self.nqp.quests.journal_rows.get(&row))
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
                let entry = self.nqp_control(JOURNAL, "edit_level");
                let submitted = entry.is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }));
                if submitted || self.nqp_clicked(frame, JOURNAL, "btn_check") {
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
                let size = self.nqp_guide_size();
                let pages = self.nqp.quests.guide.len().div_ceil(size);
                if pages > 0
                    && (self.nqp_clicked(frame, JOURNAL, "btn_down")
                        || self.nqp_clicked(frame, JOURNAL, "btn_up"))
                {
                    self.nqp.quests.guide_page = if self.nqp_clicked(frame, JOURNAL, "btn_up") {
                        (self.nqp.quests.guide_page + 1).min(pages - 1)
                    } else {
                        self.nqp.quests.guide_page.saturating_sub(1)
                    };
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
                    if self.nqp_clicked(frame, JOURNAL, &format!("btn_select_{slot}"))
                        && let Some(location) = self.nqp_quest(id).and_then(|row| number(row.get("location")))
                    {
                        self.open_nqp_map(location as u32);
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
                    node.button_visual = if active.is_some_and(|active| active.name == tab.name) {
                        cs_ui::tree::ButtonVisual::Pressed
                    } else {
                        cs_ui::tree::ButtonVisual::Normal
                    };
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
                let heading = number(quest.get("heading")).and_then(|id| {
                    self.content
                        .tables
                        .get("quest_headings")?
                        .get(id as u32)
                        .map(|row| {
                            (
                                number(row.get("order")).unwrap_or_default(),
                                id,
                                self.nqp_row_text(row, "title"),
                            )
                        })
                });
                if heading.is_none() && !include_ungrouped {
                    return None;
                }
                let title = self.nqp_row_text(quest, "title");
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
        let default_text = self.nqp_control(JOURNAL, "txt_default");
        let Some(window) = self.ui.windows.window_mut(window) else {
            return;
        };
        let tree = &mut window.tree;
        let default = default_text
            .or_else(|| tree.find(["txt_default"]))
            .and_then(|id| tree.node(id))
            .and_then(|node| {
                let NodeKind::Text(text) = &node.kind else {
                    return None;
                };
                Some(text.clone())
            })
            .unwrap_or_else(default_text_spec);
        tree.clear_tree_rows(tree_id);
        self.nqp.quests.journal_checks.clear();
        self.nqp.quests.journal_rows.clear();
        let mut last_heading = None;
        let mut parent = tree_id;
        for (heading, quest, label) in quests {
            if heading != last_heading {
                last_heading = heading;
                parent = tree_id;
                if let Some((_, _, label)) = &last_heading
                    && let Some(node) = append_journal_row(tree, tree_id, &default, label, None)
                {
                    if let Some(node) = tree.node_mut(node)
                        && let ControlState::TreeNode(state) = &mut node.control
                    {
                        state.expanded = true;
                    }
                    parent = node;
                }
            }
            if let Some(row) = append_journal_row(
                tree,
                parent,
                &default,
                &label,
                Some(self.nqp.quests.tracked.contains(&quest)),
            ) {
                self.nqp.quests.journal_rows.insert(row, quest);
                if let Some(button) = tree.find_from(row, ["track"]) {
                    self.nqp.quests.journal_checks.insert(button, quest);
                }
            }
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
        let level = u64::from(level);
        self.nqp.quests.guide = self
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
                .then(|| number(row.get("id")).map(|id| id as u32))
                .flatten()
            })
            .collect();
        self.nqp.quests.guide_page = 0;
        self.draw_nqp_guide();
    }

    fn draw_nqp_guide(&mut self) {
        let size = self.nqp_guide_size();
        let page = self.nqp.quests.guide_page;
        let pages = self.nqp.quests.guide.len().div_ceil(size);
        let label = if pages == 0 {
            String::new()
        } else {
            self.nqp_text(
                "quests.guide.page",
                &[
                    // Numbers, for `{page:int}` slots (STR-010; Q-1565).
                    ("page", Arg::UInt(page as u64 + 1)),
                    ("pages", Arg::UInt(pages as u64)),
                ],
            )
        };
        self.nqp_set_text(JOURNAL, "text_page", label);
        for slot in 0..10 {
            let quest = (slot < size)
                .then(|| self.nqp.quests.guide.get(page * size + slot))
                .flatten()
                .and_then(|&id| self.nqp_quest(id));
            let title = quest
                .map(|row| self.nqp_row_text(row, "title"))
                .unwrap_or_default();
            let summary = quest
                .map(|row| self.nqp_row_text(row, "summary"))
                .unwrap_or_default();
            let map = quest
                .and_then(|row| number(row.get("location")))
                .is_some_and(|id| self.nqp_location(id as u32).is_some());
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

    fn toggle_nqp_track(&mut self, quest: u32) {
        let max = self
            .content
            .profile
            .int("nqp.tracker.max")
            .unwrap_or(4)
            .clamp(1, 16) as usize;
        if self.nqp.quests.tracked.contains(&quest) {
            self.nqp.quests.tracked.retain(|id| *id != quest);
            self.nqp.quests.folded.remove(&quest);
        } else if self.nqp.quests.tracked.len() < max {
            self.nqp.quests.tracked.push(quest);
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
        let tracked = self
            .nqp
            .quests
            .tracked
            .iter()
            .filter_map(|&id| {
                let record = self.nqp.quests.record(id)?;
                let title = self.nqp_quest_title(id);
                let bytes = self.content.profile.int("nqp.tracker.title_bytes").unwrap_or(20) as usize;
                let suffix = self.nqp_status_suffix(Some(record.status)).unwrap_or_default();
                let title = tracker_title(&title, bytes, &suffix);
                let lines = if self.nqp.quests.folded.contains(&id) {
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
                Some((id, title, lines, ready))
            })
            .collect::<Vec<_>>();
        if tracked.is_empty() {
            self.ui.windows.hide_immediately(id);
            return;
        }
        self.nqp_set_text(TRACKER, "str_title", tracked.len().to_string());
        let minimized = self.nqp.quests.tracker_minimized;
        self.nqp_hidden(TRACKER, "bar_list", minimized);
        self.nqp_hidden(TRACKER, "btn_max", !minimized);
        self.nqp_hidden(TRACKER, "btn_mini", minimized);
        let roles = [
            "bar_list",
            "txt_line",
            "btn_line_title",
            "img_middle",
            "img_bottom",
            "bar_title",
        ]
        .map(|role| self.nqp_control(TRACKER, role));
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
        let mut tracker_end = None;
        if let [Some(parent), Some(text), Some(button), middle, bottom, bar_title] = roles
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            let tree = &mut window.tree;
            for row in self.nqp.quests.tracker_rows.drain(..) {
                tree.remove_subtree(row);
            }
            self.nqp.quests.tracker_buttons.clear();
            tree.set_hidden(text, true);
            tree.set_hidden(button, true);
            if let Some(parent) = tree.node_mut(parent) {
                parent.pointer_children = true;
            }
            use cs_ui::text::TextMetrics;
            let scale = tree.scale();
            let pitch = match tree.node(text).map(|node| &node.kind) {
                Some(NodeKind::Text(spec)) => {
                    let height = self
                        .controls
                        .text_metrics()
                        .measure(&spec.font, 1.0, " ")
                        .line_height;
                    height.round().max(1.0) as i32 + 1
                }
                _ => 1,
            };
            let mut y = 0;
            for (quest, title, lines, ready) in tracked {
                if let Some(node) = tree.copy_subtree(button, parent, [0, y]) {
                    super::super::set_button_labels(tree, node, &title);
                    for child in tree
                        .node(node)
                        .map(|node| node.children().to_vec())
                        .unwrap_or_default()
                    {
                        if let Some(child) = tree.node_mut(child)
                            && let NodeKind::Text(spec) = &mut child.kind
                        {
                            spec.colour = if ready { colours[1] } else { colours[0] };
                        }
                    }
                    self.nqp.quests.tracker_rows.push(node);
                    self.nqp.quests.tracker_buttons.insert(node, quest);
                }
                y += pitch;
                for line in lines {
                    if let Some(node) = tree.copy_subtree(text, parent, [0, y]) {
                        if let Some(node) = tree.node_mut(node) {
                            node.text = Some(line);
                            if let NodeKind::Text(spec) = &mut node.kind {
                                spec.colour = if ready { colours[3] } else { colours[2] };
                            }
                        }
                        self.nqp.quests.tracker_rows.push(node);
                    }
                    y += pitch;
                }
            }
            let top = if minimized {
                bar_title
                    .and_then(|node| tree.node(node))
                    .map(|node| node.rect[3])
            } else {
                tree.node(parent)
                    .map(|node| node.rect[1].saturating_add(scale.pixels(y)))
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
            let [w, h] = self.ui.windows.viewport().map(|value| value as i32);
            self.ui.windows.move_to(id, [w - (r - l), (h - (b - t)) / 4]);
        }
    }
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

fn append_journal_row(
    tree: &mut cs_ui::tree::UiTree,
    parent: NodeId,
    default: &cs_formats::layout::Text,
    label: &str,
    track: Option<bool>,
) -> Option<NodeId> {
    let row = tree.append_layout(parent, &layout("quest_row", NodeKind::TreeNode, [0; 4]))?;
    let text = tree.append_layout(
        row,
        &layout("quest_title", NodeKind::Text(default.clone()), [0; 4]),
    )?;
    tree.node_mut(text)?.text = Some(label.to_owned());
    if let Some(checked) = track {
        let button = tree.append_layout(
            row,
            &layout(
                "track",
                NodeKind::Button {
                    mode: cs_formats::layout::ButtonMode::Toggle,
                    hit: None,
                },
                [0, 0, 16, 16],
            ),
        )?;
        let node = tree.node_mut(button)?;
        if let ControlState::Button(button) = &mut node.control {
            button.set_checked(checked);
        }
        let caption = tree.append_layout(
            button,
            &layout("tick", NodeKind::Text(default.clone()), [0, 0, 16, 16]),
        )?;
        tree.node_mut(caption)?.text = Some(if checked { "✓" } else { "□" }.to_owned());
    }
    Some(row)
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
}
