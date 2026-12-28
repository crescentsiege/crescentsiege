use cs_formats::{layout::NodeKind, strings::player::fold_case};
use cs_profile::{
    ProfileValue,
    engine::hud::{Relation, RelationUse},
};
use cs_ui::{NodeId, UiEvent, UiFrame, tree::UiTree};
use cs_world::entities::{Entity, EntityId, Kind};

use super::{FrontRuntime, int, string_field};
use crate::hud::windows::set_button_labels;
use crate::{
    front::pick::Rules,
    session::{m11::ClientMessage, messages::state_bits},
};

const MENU: &str = "player_menu";

#[derive(Default)]
pub(super) struct Menu {
    target: Option<EntityId>,
    buttons: Vec<(NodeId, String, String)>,
    shift: i32,
    /// CSC-102 (Q-2500): the nodes `menu.close_gaps` moved, by how far, and the pictures it hid.
    moved: Vec<(NodeId, i32)>,
    hid: Vec<NodeId>,
}

fn condition(value: &str, mut mark: impl FnMut(&str) -> bool) -> bool {
    value.trim().is_empty()
        || value.split('|').any(|group| {
            group.split('&').all(|term| {
                let term = term.trim();
                if let Some(term) = term.strip_prefix('!') {
                    !mark(term.trim())
                } else {
                    mark(term)
                }
            })
        })
}

impl FrontRuntime {
    pub(in crate::front) fn toggle_social_player_menu(&mut self) {
        if self.social_showing(MENU) {
            self.close_social_menu();
            return;
        }
        if self
            .current_setting("interface.mini_menu")
            .and_then(toml::Value::as_bool)
            == Some(false)
        {
            return;
        }
        let Some(id) = self.social_window(MENU) else {
            return;
        };
        let Some(world) = self.world_entities.as_ref() else {
            return;
        };
        let Some((target, own, player)) = world.selected.and_then(|id| {
            Some((
                world.store.get(id)?,
                world.store.own_entity()?,
                self.player.as_ref()?,
            ))
        }) else {
            return;
        };
        let Some(cursor) = self.input.frame.mouse.cursor else {
            return;
        };
        let rules = Rules {
            content: &self.content,
            zone: player.zone,
            nation: own.nation,
            hide_other_characters: world.hide_other_characters,
            hostility: world.hostility(&self.content),
        };
        let relation = rules.relation(target, RelationUse::Target);
        let profile = &self.content.profile;
        let matches =
            |value: &str| condition(value, |term| self.player_menu_mark(target, own, relation, term));
        if target.kind != Kind::Player
            || self.is_merchant(target.id)
            || !matches(profile.str("menu.open_when").unwrap_or("player_ally"))
        {
            return;
        }
        let target = target.id;
        let dynamic: Vec<_> = profile
            .list("menu.dynamic")
            .unwrap_or_default()
            .iter()
            .filter(|row| string_field(row, "when").is_none_or(matches))
            .take_while(|row| !string_field(row, "stop_when").is_some_and(matches))
            .filter_map(|row| {
                Some((
                    self.social_format(string_field(row, "label")?, &[]),
                    string_field(row, "action")?.to_owned(),
                    string_field(row, "arg").unwrap_or_default().to_owned(),
                ))
            })
            .collect();
        let fixed: Vec<_> = profile
            .list("menu.fixed")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                Some((
                    format!("base_default/{}", string_field(row, "control")?),
                    string_field(row, "action")?.to_owned(),
                    string_field(row, "arg").unwrap_or_default().to_owned(),
                    crate::m10::field(row, "shown") != Some(&ProfileValue::Bool(false)),
                ))
            })
            .collect();
        self.restore_social_menu();
        let mut buttons = Vec::new();
        let mut visible = 0;
        let mut slots = 0;
        let mut last = self.social_rect(MENU, "img_head").map(|rect| rect[3]);
        for index in 0..16 {
            let button = format!("btn_dynamic{index:02}");
            let image = format!("img_dynamic{index:02}");
            let Some(node) = self.social_control(MENU, &button) else {
                self.social_hidden(MENU, &image, true);
                continue;
            };
            slots += 1;
            let entry = dynamic.get(visible);
            self.social_hidden(MENU, &button, entry.is_none());
            self.social_hidden(MENU, &image, entry.is_none());
            if let Some((label, action, arg)) = entry {
                if let Some(window) = self.ui.windows.window_mut(id) {
                    set_button_labels(&mut window.tree, node, label);
                }
                buttons.push((node, action.clone(), arg.clone()));
                last = self
                    .social_rect(MENU, &image)
                    .or_else(|| self.social_rect(MENU, &button))
                    .map(|rect| rect[3])
                    .or(last);
                visible += 1;
            }
        }
        let rows: Vec<_> = fixed
            .iter()
            .filter_map(|(path, _, _, shown)| Some((self.social_control(MENU, path)?, *shown)))
            .collect();
        for (path, action, arg, shown) in fixed {
            self.social_hidden(MENU, &path, !shown);
            if shown && let Some(node) = self.social_control(MENU, &path) {
                buttons.push((node, action, arg));
            }
        }
        let gaps = if self.content.profile.bool("menu.close_gaps") == Some(true) {
            self.close_menu_gaps(&rows)
        } else {
            0
        };

        let trim = self
            .social_rect(MENU, "img_dynamic00")
            .map_or(0, |rect| (rect[3] - rect[1]).max(0) * (slots - visible) as i32);
        let shift = last
            .zip(self.social_rect(MENU, "base_default"))
            .map_or(0, |(last, base)| last - base[1]);
        self.move_menu_base(shift);
        let offset = self
            .ui
            .windows
            .scale()
            .pixels(int(&self.content.profile, "menu.offset_x", 45i32));
        self.social.menu.target = Some(target);
        self.social.menu.buttons = buttons;
        self.social.menu.shift = shift;
        self.ui.windows.show(id, true);
        if let Some(window) = self.ui.windows.window(id) {
            let [l, t, r, b] = window.rect();
            let height = (b - t - trim - gaps).max(0);
            self.ui.windows.set_region(id, [l, t, r, t + height]);
            self.social_place(
                id,
                [
                    (cursor.x as i32).saturating_add(offset),
                    (cursor.y as i32).saturating_sub(height / 2),
                ],
            );
        }
    }

    fn player_menu_mark(
        &self,
        target: &Entity,
        own: &Entity,
        relation: Option<Relation>,
        term: &str,
    ) -> bool {
        let local = term.strip_prefix("me:");
        let entity = if local.is_some() { own } else { target };
        let term = local.unwrap_or(term);
        let tag = entity.social.as_ref();
        let clan = tag.and_then(|tag| tag.clan.as_ref()).filter(|clan| clan.id != 0);
        let range = |term: &str, prefix: &str, value: u8| {
            term.strip_prefix(prefix)
                .and_then(|range| range.split_once('-'))
                .and_then(|(a, b)| Some((a.parse::<u8>().ok()?, b.parse::<u8>().ok()?)))
                .is_some_and(|(a, b)| (a..=b).contains(&value))
        };
        match term {
            "player_ally" => local.is_none() && relation == Some(Relation::PlayerAlly),
            "player_enemy" => local.is_none() && relation == Some(Relation::PlayerEnemy),
            "self" => target.id == own.id || local.is_some(),
            "in_clan" => clan.is_some(),
            "clan_chief" => {
                clan.is_some_and(|clan| clan.duty == int(&self.content.profile, "clans.chief_duty", 1u8))
            }
            "in_alliance" => clan.is_some_and(|clan| clan.alliance != 0),
            "alliance_leader" => self.social.menu_alliance_leader(),
            "gm" => entity.state & state_bits::GM != 0 || local.is_some() && self.input.world.gm_level > 0,
            "room" => tag.is_some_and(|tag| tag.room.is_some()) || local.is_some() && self.in_social_room(),
            "selected_self" => target.id == own.id,
            "hostile" => local.is_none() && self.world_hostile(target.id),
            "kind:player" => entity.kind == Kind::Player,
            "party" => self.social_party_contains(entity.id),
            "top_clan" => local.is_some() && self.own_top_clan(),
            "clan_war" | "clan_battle_opponent" => {
                clan.is_some_and(|clan| self.social.menu_clan_relation(clan.id, term))
            }
            "friend" => self.social.friends.contains(&entity.name),
            "blocked" => self.friends_is_blocked(fold_case(&entity.name).as_ref()),
            _ => {
                crate::hud::plates::mark(entity, own, term)
                    || clan.is_some_and(|clan| {
                        range(term, "clan_tier:", clan.tier)
                            || range(term, "clan_grade:", clan.grade)
                            || term.strip_prefix("clan_perm:").is_some_and(|column| {
                                table_flag(self, "clan_duties", clan.duty, "permissions", column)
                            })
                            || term.strip_prefix("clan_feature:").is_some_and(|column| {
                                table_flag(self, "clan_tiers", clan.tier, "features", column)
                            })
                    })
            }
        }
    }

    pub(super) fn player_menu_input(&mut self, frame: &UiFrame) {
        if !self.social_showing(MENU) {
            self.restore_social_menu();
            self.social.menu.target = None;
            return;
        }
        let click = self
            .social
            .menu
            .buttons
            .iter()
            .find(|(node, _, _)| frame.events.contains(&UiEvent::Click { node: *node }))
            .cloned();
        if let Some((_, action, arg)) = click {
            let id = self.social.menu.target;
            self.close_social_menu();
            if let Some(id) = id {
                self.player_menu_action(id, &action, &arg);
            }
        } else if frame.input.left.release {
            self.close_social_menu();
        }
    }

    fn player_menu_action(&mut self, id: EntityId, action: &str, arg: &str) {
        let Some(name) = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.get(id))
            .filter(|entity| entity.kind == Kind::Player && !entity.hidden_enemy())
            .map(|entity| entity.name.clone())
        else {
            return;
        };
        match action {
            "whisper" => self.choose_social_whisper(&name),
            "friend_add" => self.social_add_friend(Some(&name)),
            "block_add" => self.social_add_block(Some(&name)),
            "clan_invite" => {
                self.social_send(ClientMessage::ClanInvite { target: id });
            }
            "alliance_invite" => {
                self.social_send(ClientMessage::AllianceInvite { target: id });
            }
            "clan_war" | "clan_battle" => {
                self.clan_war_action(action, Some(id), None);
            }
            "trade" => self.trade_ask_target(Some(id)),
            "party_invite" | "party_request" | "party_remove" => self.party_menu_action(action, id, name),
            "print" => self.social_line(
                arg,
                &[],
                int(&self.content.profile, "menu.print_colour", 0xffffff00u32),
            ),
            "command" => {
                self.run_social_command(arg, true);
            }
            "social" if arg == "friend_add" => self.social_add_friend(Some(&name)),
            "social" if arg == "block_add" => self.social_add_block(Some(&name)),
            "social" if matches!(arg, "clan_war" | "clan_battle" | "clan_surrender") => {
                self.clan_war_action(arg, Some(id), None);
            }
            "social" => {
                self.social_action(arg);
            }
            "window" => self.hud_window(arg, false),
            "duel" => self.war_command(cs_profile::engine::hud::Action::Duel, Some(&name)),
            _ => {}
        }
    }

    pub(in crate::front) fn close_social_menu(&mut self) {
        self.social_hide(MENU);
        self.restore_social_menu();
        self.social.menu.target = None;
        self.social.menu.buttons.clear();
    }

    fn restore_social_menu(&mut self) {
        let shift = std::mem::take(&mut self.social.menu.shift);
        self.move_menu_base(-shift);
        let moved = std::mem::take(&mut self.social.menu.moved);
        let hid = std::mem::take(&mut self.social.menu.hid);
        if let Some(id) = self.social_window(MENU)
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            for (node, dy) in moved {
                shift_group(&mut window.tree, node, -dy);
            }
            for node in hid {
                window.tree.set_hidden(node, false);
            }
        }
        if let Some(id) = self.social_window(MENU)
            && let Some(window) = self.ui.windows.window(id)
            && let Some(root) = window.tree.root()
            && let Some([_, top, _, bottom]) = window.tree.layout_rect(root)
        {
            let [l, t, r, _] = window.rect();
            self.ui
                .windows
                .set_region(id, [l, t, r, t.saturating_add(bottom - top)]);
        }
    }

    /// CSC-102 (Q-2500), `menu.close_gaps`: the shown fixed controls of `rows` (control, shown), in layout order,
    /// take the tops of all of them from the first on; the pictures of `base_default` whose middle lies in the rows
    /// freed at the end hide and those below move up. Returns the freed height, by which the window shrinks.
    fn close_menu_gaps(&mut self, rows: &[(NodeId, bool)]) -> i32 {
        let (Some(id), Some(base)) = (
            self.social_window(MENU),
            self.social_control(MENU, "base_default"),
        ) else {
            return 0;
        };
        let Some(window) = self.ui.windows.window_mut(id) else {
            return 0;
        };
        let tree = &mut window.tree;
        let mut rows: Vec<_> = rows
            .iter()
            .filter_map(|&(node, shown)| Some((node, shown, tree.node(node)?.rect)))
            .collect();
        let mut seen = Vec::new();
        rows.retain(|(node, _, _)| {
            let new = !seen.contains(node);
            seen.push(*node);
            new
        });
        // Stable: rows at one height keep the list's order.
        rows.sort_by_key(|(_, _, rect)| rect[1]);
        let tops: Vec<i32> = rows.iter().map(|(_, _, rect)| rect[1]).collect();
        let (Some(&first), Some(end)) = (tops.first(), rows.iter().map(|(_, _, rect)| rect[3]).max()) else {
            return 0;
        };
        let mut start = first;
        let mut moved = Vec::new();
        for (&(node, _, [_, top, _, bottom]), &place) in rows.iter().filter(|(_, shown, _)| *shown).zip(&tops)
        {
            let dy = place - top;
            if dy != 0 {
                shift_group(tree, node, dy);
                moved.push((node, dy));
            }
            start = start.max(bottom + dy);
        }
        let freed = (end - start).max(0);
        let mut hid = Vec::new();
        if freed > 0 {
            let mut pending = tree
                .node(base)
                .map_or_else(Vec::new, |node| node.children().to_vec());
            while let Some(child) = pending.pop() {
                let Some(node) = tree.node(child) else { continue };
                match node.kind {
                    NodeKind::Image { .. } => {
                        let middle = (node.rect[1] + node.rect[3]) / 2;
                        if middle >= end {
                            shift_group(tree, child, -freed);
                            moved.push((child, -freed));
                        } else if middle >= start && !node.hidden {
                            tree.set_hidden(child, true);
                            hid.push(child);
                        }
                    }
                    NodeKind::Button { .. } => {}
                    _ => pending.extend(node.children().iter().copied()),
                }
            }
        }
        self.social.menu.moved = moved;
        self.social.menu.hid = hid;
        freed
    }

    fn move_menu_base(&mut self, dy: i32) {
        if dy == 0 {
            return;
        }
        if let (Some(id), Some(base)) = (
            self.social_window(MENU),
            self.social_control(MENU, "base_default"),
        ) && let Some(window) = self.ui.windows.window_mut(id)
        {
            shift_group(&mut window.tree, base, dy);
        }
    }
}

fn table_flag(front: &FrontRuntime, table: &str, id: u8, column: &str, name: &str) -> bool {
    use cs_formats::table::Value;
    let Some(table) = front.content.tables.get(table) else {
        return false;
    };
    let Some(row) = table.get(u32::from(id)) else {
        return false;
    };
    let inherited = if column == "permissions" && row.get("chief") == Some(Value::Bool(true)) {
        table
            .get(u32::from(int(&front.content.profile, "clans.chief_duty", 1u8)))
            .unwrap_or(row)
    } else {
        row
    };
    match inherited.get(column) {
        Some(Value::Flags(flags)) => flags.names().any(|flag| flag == name),
        _ => false,
    }
}

fn shift_group(tree: &mut UiTree, node: NodeId, dy: i32) {
    let Some(node) = tree.node_mut(node) else { return };
    let translate = |[l, t, r, b]: [i32; 4]| [l, t.saturating_add(dy), r, b.saturating_add(dy)];
    for rect in std::iter::once(&mut node.rect)
        .chain(node.drag.iter_mut())
        .chain(node.hit.iter_mut())
    {
        *rect = translate(*rect);
    }
    for child in node.children().to_vec() {
        shift_group(tree, child, dy);
    }
}

#[cfg(test)]
mod tests {
    use cs_platform::input::CursorPosition;
    use cs_proto::{self as p, ClientMessage as Request};

    use super::*;
    use crate::front::social_test::Fixture;

    fn fixture() -> Fixture {
        let mut f = Fixture::new(
            r#"
menu.offset_x=22
menu.open_when="player_ally"
menu.dynamic=[
  {label="test.skip", action="none", when="unknown"},
  {label="test.add", action="friend_add", when="player_ally & !unknown"},
  {label="test.stop", action="none", when="player_ally", stop_when="!unknown"},
  {label="test.skip", action="none"},
]
menu.fixed=[
  {control="btn_block", action="block_add", shown=false},
  {control="btn_visible", action="block_add"},
]
"#,
            &[(
                MENU,
                &[
                    "img_head",
                    "base_dynamic",
                    "base_dynamic/btn_dynamic00",
                    "base_dynamic/btn_dynamic00/text_label",
                    "base_dynamic/img_dynamic00",
                    "base_dynamic/btn_dynamic01",
                    "base_dynamic/img_dynamic01",
                    "base_default",
                    "base_default/btn_block",
                    "base_default/btn_visible",
                ],
            )],
            |source| {
                source.insert("strings/en/test.toml", "\"test.add\"='Add a friend'");
            },
        );
        f.spawn(2, "Mica", 1, [0.0; 3], None);
        f.spawn(3, "Elm", 1, [0.0; 3], None);
        f.front.world_entities.as_mut().unwrap().selected = Some(2);
        f.front.input.frame.mouse.cursor = Some(CursorPosition { x: 633.0, y: 477.0 });
        f
    }

    #[test]
    fn t_csc_100_player_menu_clamps_to_viewport_and_second_press_closes() {
        let mut f = fixture();
        f.front.toggle_social_player_menu();
        assert!(f.visible(MENU));
        let [x, y, right, bottom] = f.front.ui.windows.window(f.window(MENU)).unwrap().rect();
        assert_eq!([x, right, bottom], [480, 640, 480]);
        assert!(y > 0);
        f.front.toggle_social_player_menu();
        assert!(!f.visible(MENU));
        f.front.world_entities.as_mut().unwrap().selected = None;
        f.front.toggle_social_player_menu();
        assert!(!f.visible(MENU));
    }

    #[test]
    fn t_csc_101_dynamic_menu_filters_stops_and_restores_layout() {
        let mut f = fixture();
        let base = f.node(MENU, "base_default").rect;
        f.front.toggle_social_player_menu();
        assert_eq!(
            f.text(MENU, "base_dynamic/btn_dynamic00/text_label"),
            "Add a friend"
        );
        assert!(!f.node(MENU, "base_dynamic/img_dynamic00").hidden);
        assert!(f.node(MENU, "base_dynamic/btn_dynamic01").hidden);
        assert!(f.node(MENU, "base_dynamic/img_dynamic01").hidden);
        let window = f.front.ui.windows.window(f.window(MENU)).unwrap().rect();
        assert_eq!(window[3] - window[1], 101);
        assert_eq!(
            f.node(MENU, "base_default").rect[1],
            f.node(MENU, "base_dynamic/img_dynamic00").rect[3]
        );
        f.front.close_social_menu();
        let window = f.front.ui.windows.window(f.window(MENU)).unwrap().rect();
        assert_eq!(window[3] - window[1], 120);
        assert_eq!(f.node(MENU, "base_default").rect[1] - window[1], base[1]);
    }

    #[test]
    fn t_csc_102_hidden_fixed_button_preserves_its_gap() {
        let mut f = fixture();
        let relative = |f: &Fixture| {
            f.node(MENU, "base_default/btn_visible").rect[1] - f.node(MENU, "base_default/btn_block").rect[1]
        };
        let gap = relative(&f);
        f.front.toggle_social_player_menu();
        assert!(f.node(MENU, "base_default/btn_block").hidden);
        assert!(!f.node(MENU, "base_default/btn_visible").hidden);
        assert_eq!(relative(&f), gap);
    }

    #[test]
    fn t_csc_103_menu_click_uses_menu_target_and_motion_closes_menu() {
        let mut f = fixture();
        f.front.toggle_social_player_menu();
        f.front.world_entities.as_mut().unwrap().selected = Some(3);
        f.front
            .player_menu_input(&f.click(MENU, "base_dynamic/btn_dynamic00"));
        assert!(!f.visible(MENU));
        assert_eq!(
            f.requests(),
            [Request::FriendAdd(p::FriendAdd { name: "Mica".into() })]
        );
        f.front.toggle_social_player_menu();
        f.front
            .player_menu_input(&f.click(MENU, "base_default/btn_visible"));
        assert_eq!(
            f.requests(),
            [Request::BlockAdd(p::BlockAdd { name: "Elm".into() })]
        );
        f.front.toggle_social_player_menu();
        f.front.ui.windows.player_moved();
        assert!(!f.visible(MENU));
    }
}
