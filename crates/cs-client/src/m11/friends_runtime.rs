use std::collections::BTreeMap;

use cs_formats::{layout::NodeKind, strings::player::fold_case};
use cs_ui::{
    UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    placement::contains,
    text::TextMetrics,
};

use super::{FrontRuntime, int, int_field};
use crate::session::{m11::ClientMessage, messages::ServerMessage, social::FriendEntry};

const PAGE: &str = "friends";
const FRIENDS: &str = "List_Friends";
const BLOCKED: &str = "List_Blocked";

#[derive(Default)]
pub(super) struct Friends {
    entries: BTreeMap<String, FriendEntry>,
    blocked: BTreeMap<String, String>,
    refresh: Option<f64>,
    add: BTreeMap<String, f64>,
    remove: Option<f64>,
    showing: bool,
    selection: Option<usize>,
}

impl Friends {
    pub(super) fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(fold_case(name).as_ref())
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.values().map(|entry| entry.name.as_str())
    }
}

impl FrontRuntime {
    pub(super) fn friends_is_blocked(&self, key: &str) -> bool {
        self.social.friends.blocked.contains_key(key)
    }

    pub(super) fn observe_friends(&mut self, message: &ServerMessage) {
        let friends = &mut self.social.friends;
        match message {
            ServerMessage::FriendList { friends: entries } => {
                friends.entries = entries
                    .iter()
                    .map(|entry| (fold_case(&entry.name).into_owned(), entry.clone()))
                    .collect();
            }
            ServerMessage::FriendStatus {
                name,
                old_name,
                online,
                party,
                removed,
            } => {
                if let Some(old) = old_name {
                    friends.entries.remove(fold_case(old).as_ref());
                }
                let key = fold_case(name).into_owned();
                if *removed {
                    friends.entries.remove(&key);
                } else {
                    friends.entries.insert(
                        key,
                        FriendEntry {
                            name: name.clone(),
                            online: *online,
                            party: *party,
                        },
                    );
                }
            }
            ServerMessage::BlockList { names } => {
                if int(&self.content.profile, "blocks.max", 50u16) > 0 {
                    friends.blocked = names
                        .iter()
                        .map(|name| (fold_case(name).into_owned(), name.clone()))
                        .collect();
                }
                let names: Vec<_> = friends.blocked.values().cloned().collect();
                self.set_chat_blocked_names(&names);
            }
            _ => return,
        }
        self.render_friends();
        if let Some(hud) = &mut self.hud {
            hud.set_social_plate_marks(
                self.social.friends.entries.keys().cloned().collect(),
                self.social.friends.blocked.keys().cloned().collect(),
            );
        }
    }

    pub(super) fn social_refresh_friends(&mut self) {
        let now = self.time.now;
        let profile = &self.content.profile;
        let gate = profile
            .float("social.gates.friend_refresh")
            .unwrap_or(3.0)
            .max(profile.float("friends.list_interval").unwrap_or(3.0));
        if self.social.friends.refresh.is_none_or(|last| now - last >= gate)
            && self.social_send(ClientMessage::FriendListRequest {})
        {
            self.social.friends.refresh = Some(now);
        }
    }

    pub(super) fn social_add_friend(&mut self, name: Option<&str>) {
        let Some(name) = name else {
            self.show_social_result("friend_add", "no_target", None, None, None);
            return;
        };
        if name.is_empty() || name.len() > 32 {
            self.show_social_result("friend_add", "name_invalid", Some(name), None, None);
            return;
        }
        let key = fold_case(name).into_owned();
        if self.social.friends.entries.contains_key(&key) {
            self.show_social_result("friend_add", "duplicate", Some(name), None, None);
            return;
        }
        let now = self.time.now;
        let gate = self
            .content
            .profile
            .float("social.gates.friend_add")
            .unwrap_or(3.0);
        self.social.friends.add.retain(|_, last| now - *last < gate);
        if !self.social.friends.add.contains_key(&key)
            && self.social_send(ClientMessage::FriendAdd {
                name: name.to_owned(),
            })
        {
            self.social.friends.add.insert(key, now);
        }
    }

    pub(super) fn social_add_block(&mut self, name: Option<&str>) {
        if int(&self.content.profile, "blocks.max", 50u16) == 0 {
            return;
        }
        if let Some(name) = name.filter(|name| !name.is_empty() && name.len() <= 32) {
            self.social_send(ClientMessage::BlockAdd {
                name: name.to_owned(),
            });
        } else {
            self.show_social_result("block_add", "no_target", None, None, None);
        }
    }

    fn selected_friend_row(&self, path: &str) -> Option<String> {
        let tree = &self.ui.windows.window(self.social_window(PAGE)?)?.tree;
        let ControlState::List(list) = &tree.node(self.social_control(PAGE, path)?)?.control else {
            return None;
        };
        Some(list.rows().get(list.selected()?)?.text.clone())
    }

    fn render_friends(&mut self) {
        let colour = |kind, default| {
            self.content
                .profile
                .get("friends.colours")
                .and_then(|row| int_field(row, kind))
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(default)
        };
        let rows = self
            .social
            .friends
            .entries
            .values()
            .map(|entry| Row {
                text: entry.name.clone(),
                colour: if entry.party {
                    colour("party", 0xffff0000)
                } else if entry.online {
                    colour("online", 0xff00ff00)
                } else {
                    colour("offline", 0xff808080)
                },
                tooltip: None,
            })
            .collect();
        let blocked = self
            .social
            .friends
            .blocked
            .values()
            .cloned()
            .map(Row::new)
            .collect();
        for (path, rows) in [(FRIENDS, rows), (BLOCKED, blocked)] {
            let key = self
                .selected_friend_row(path)
                .map(|name| fold_case(&name).into_owned());
            if let Some(node) = self.social_node_mut(PAGE, path)
                && let ControlState::List(list) = &mut node.control
            {
                list.set_rows(rows);
                list.set_selected(
                    key.and_then(|key| list.rows().iter().position(|row| fold_case(&row.text) == key)),
                );
            }
        }
    }

    pub(super) fn friends_input(&mut self, frame: &UiFrame) {
        let showing = self.social_showing(PAGE);
        if showing && !self.social.friends.showing {
            self.social_refresh_friends();
            self.render_friends();
        }
        self.social.friends.showing = showing;
        if !showing {
            return;
        }
        self.scroll_friends(frame);
        let target = self.social_target_name();
        let selected = self.selected_friend_row(FRIENDS);
        if self.social_clicked(frame, PAGE, "Btn_Add") {
            self.social_add_friend(target.as_deref());
        }
        if self.social_clicked(frame, PAGE, "Btn_Block") {
            self.social_add_block(target.as_deref());
        }
        if self.social_clicked(frame, PAGE, "Btn_Unblock")
            && let Some(name) = self.selected_friend_row(BLOCKED)
        {
            self.social_send(ClientMessage::BlockRemove { name });
        }
        if self.social_clicked(frame, PAGE, "Btn_Refresh") {
            self.social_refresh_friends();
        }
        if let Some(name) = selected {
            if self.social_clicked(frame, PAGE, "Btn_Delete") {
                let now = self.time.now;
                let gate = self
                    .content
                    .profile
                    .float("social.gates.friend_remove")
                    .unwrap_or(3.0);
                if self.social.friends.remove.is_none_or(|last| now - last >= gate)
                    && self.social_send(ClientMessage::FriendRemove { name: name.clone() })
                {
                    self.social.friends.remove = Some(now);
                }
            }
            if self.social_clicked(frame, PAGE, "Btn_Whisper") {
                self.choose_social_whisper(&name);
            }
            if self.social_clicked(frame, PAGE, "Btn_Party")
                && self
                    .social
                    .friends
                    .entries
                    .get(fold_case(&name).as_ref())
                    .is_some_and(|entry| entry.online)
            {
                self.party_invite_name(name);
            }
        }
    }

    fn scroll_friends(&mut self, frame: &UiFrame) {
        let (Some(id), Some(node)) = (self.social_window(PAGE), self.social_control(PAGE, FRIENDS)) else {
            return;
        };
        let scroll = self.social_control(PAGE, "scrollbar_list");
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let tree = &mut window.tree;
        let scale = tree.scale();
        let slider = scroll.and_then(|node| super::slider(tree, node));
        let requested = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if Some(*node) == slider => usize::try_from(*value).ok(),
            _ => None,
        });
        let Some(node) = tree.node_mut(node) else { return };
        let (NodeKind::List { font, .. }, ControlState::List(list)) = (&node.kind, &mut node.control) else {
            return;
        };
        let cell = self
            .controls
            .text_metrics()
            .measure(font, scale.factor() as f32, "M")
            .line_height
            .ceil() as i32;
        let height = node.rect[3].saturating_sub(node.rect[1]);
        let shown = if cell > 0 && height > cell {
            1 + (height - cell - 1) / (cell + list.spacing).max(1)
        } else {
            0
        };
        let max = list.rows().len().saturating_sub(shown as usize);
        let wheel = if frame.input.cursor.is_some_and(|point| contains(node.rect, point)) {
            (frame.input.wheel[1] + frame.camera_wheel[1]).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        if wheel != 0.0 && !frame.input.left.press {
            list.set_selected(self.social.friends.selection);
        }
        self.social.friends.selection = list.selected();
        let first = requested
            .unwrap_or_else(|| {
                list.first_row().saturating_add_signed(if wheel > 0.0 {
                    -1
                } else {
                    isize::from(wheel < 0.0)
                })
            })
            .min(max);
        list.set_first_row(first);
        if let Some(scroll) = scroll {
            tree.set_hidden(scroll, max == 0);
        }
        if let Some(node) = slider.and_then(|id| tree.node_mut(id))
            && let ControlState::Slider(slider) = &mut node.control
        {
            slider.page = shown;
            slider.set(0, max as i32, first as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

    use super::*;
    use crate::front::social_test::Fixture;

    fn fixture(config: &str) -> Fixture {
        Fixture::new(
            config,
            &[(
                PAGE,
                &[
                    FRIENDS,
                    BLOCKED,
                    "scrollbar_list",
                    "Btn_Add",
                    "Btn_Delete",
                    "Btn_Whisper",
                    "Btn_Party",
                    "Btn_Refresh",
                    "Btn_Block",
                    "Btn_Unblock",
                ],
            )],
            |source| {
                source.insert(
                    "strings/en/social.toml",
                    "\"social.code.no_target\"='Choose a player'",
                );
            },
        )
    }

    fn click(f: &mut Fixture, button: &str) {
        f.front.friends_input(&f.click(PAGE, button));
    }

    fn rows<'a>(f: &'a Fixture, path: &str) -> Vec<(&'a str, u32)> {
        let ControlState::List(list) = &f.node(PAGE, path).control else {
            panic!("expected list")
        };
        list.rows()
            .iter()
            .map(|row| (row.text.as_str(), row.colour))
            .collect()
    }

    #[test]
    fn t_csc_110_friend_list_sorts_colours_and_replaces_status_rows() {
        let mut f = fixture("friends.list_interval=6");
        f.front.social_show(PAGE).unwrap();
        click(&mut f, "Btn_Refresh");
        assert!(f.requests().is_empty());
        f.at(6.0);
        click(&mut f, "Btn_Refresh");
        assert_eq!(
            f.requests(),
            [Request::FriendListRequest(p::FriendListRequest {})]
        );
        let friend = |name: &str, online, party| p::FriendEntry {
            name: name.into(),
            online,
            party,
        };
        f.reply(Reply::FriendList(p::FriendList {
            friends: vec![
                friend("Zinnia", true, true),
                friend("mica", true, false),
                friend("Elm", false, false),
            ],
        }));
        assert_eq!(
            rows(&f, FRIENDS),
            [("Elm", 0xff808080), ("mica", 0xff00ff00), ("Zinnia", 0xffff0000)]
        );
        f.reply(Reply::FriendStatus(p::FriendStatus {
            name: "Ash".into(),
            old_name: Some("MICA".into()),
            online: false,
            party: false,
            removed: false,
        }));
        f.reply(Reply::FriendStatus(p::FriendStatus {
            name: "elm".into(),
            old_name: None,
            online: false,
            party: false,
            removed: true,
        }));
        assert_eq!(rows(&f, FRIENDS), [("Ash", 0xff808080), ("Zinnia", 0xffff0000)]);
        f.reply(Reply::BlockList(p::BlockList {
            names: vec!["Mica".into()],
        }));
        assert_eq!(rows(&f, BLOCKED)[0].0, "Mica");
    }

    #[test]
    fn t_csc_111_friend_buttons_gate_add_per_name_and_remove_selected_row() {
        let mut f = fixture("");
        f.front.social_show(PAGE).unwrap();
        click(&mut f, "Btn_Add");
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Choose a player"
        );
        f.spawn(2, "Mica", 1, [0.0; 3], None);
        f.spawn(3, "Elm", 1, [0.0; 3], None);
        f.front.world_entities.as_mut().unwrap().selected = Some(2);
        click(&mut f, "Btn_Add");
        click(&mut f, "Btn_Add");
        f.front.world_entities.as_mut().unwrap().selected = Some(3);
        click(&mut f, "Btn_Add");
        assert_eq!(
            f.requests(),
            [
                Request::FriendAdd(p::FriendAdd { name: "Mica".into() }),
                Request::FriendAdd(p::FriendAdd { name: "Elm".into() }),
            ]
        );
        f.reply(Reply::FriendList(p::FriendList {
            friends: vec![p::FriendEntry {
                name: "Elm".into(),
                online: false,
                party: false,
            }],
        }));
        f.at(3.0);
        click(&mut f, "Btn_Add");
        let ControlState::List(list) = &mut f.front.social_node_mut(PAGE, FRIENDS).unwrap().control else {
            panic!("expected list");
        };
        list.set_selected(Some(0));
        click(&mut f, "Btn_Delete");
        click(&mut f, "Btn_Delete");
        click(&mut f, "Btn_Block");
        assert_eq!(
            f.requests(),
            [
                Request::FriendRemove(p::FriendRemove { name: "Elm".into() }),
                Request::BlockAdd(p::BlockAdd { name: "Elm".into() }),
            ]
        );
    }

    #[test]
    fn t_csc_112_blocked_chat_is_case_insensitive_and_exempts_gm() {
        for hide in [true, false] {
            let mut f = fixture(&format!("blocks.hide_chat={hide}"));
            f.reply(Reply::BlockList(p::BlockList {
                names: vec!["mIcA".into()],
            }));
            f.chat(p::ChatChannel::Say, "Mica", "Regular line", false);
            f.chat(p::ChatChannel::Gm, "MICA", "GM line", true);
            let hud = f.front.hud().unwrap();
            let has = |text| hud.lines().iter().any(|line| line.text.contains(text));
            assert_eq!(has("Regular line"), !hide);
            assert!(has("GM line"));
        }
    }
}
