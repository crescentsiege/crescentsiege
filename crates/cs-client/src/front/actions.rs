//! Named screen actions shared by interactive and scripted input (GST-196).

use cs_ui::BoxAnswer;

use super::messages::{Credential, StatPoints};

/// A headless or interactive action on the current front-end screen (GST-196).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "action", content = "args", deny_unknown_fields)]
pub enum ScreenAction {
    // GST-034
    #[serde(rename = "splash.skip")]
    SplashSkip,
    #[serde(rename = "splash.click")]
    SplashClick,
    // GST-041
    #[serde(rename = "login.submit")]
    LoginSubmit {
        account: Credential,
        password: Credential,
    },
    #[serde(rename = "login.quit")]
    LoginQuit,
    #[serde(rename = "login.options")]
    LoginOptions,
    #[serde(rename = "login.homepage")]
    LoginHomepage,
    #[serde(rename = "login.register")]
    LoginRegister {
        account: Credential,
        password: Credential,
    },
    #[serde(rename = "login.tab")]
    LoginTab,
    // GST-054, GST-057
    #[serde(rename = "notice.close")]
    NoticeClose,
    #[serde(rename = "world_list.select_group")]
    WorldListSelectGroup { group: usize },
    #[serde(rename = "world_list.select_world")]
    WorldListSelectWorld { world: u16 },
    #[serde(rename = "world_list.connect")]
    WorldListConnect { world: u16 },
    #[serde(rename = "world_list.connect_button")]
    WorldListConnectButton,
    #[serde(rename = "world_list.move")]
    WorldListMove { direction: Direction },
    #[serde(rename = "world_list.open_group")]
    WorldListOpenGroup,
    #[serde(rename = "world_list.close_group")]
    WorldListCloseGroup,
    #[serde(rename = "world_list.jump")]
    WorldListJump { edge: ListEdge },
    #[serde(rename = "world_list.wheel")]
    WorldListWheel { notches: i32 },
    #[serde(rename = "world_list.enter")]
    WorldListEnter,
    // GST-072
    #[serde(rename = "nation.choose")]
    NationChoose { nation: u8 },
    #[serde(rename = "nation.confirm")]
    NationConfirm {
        #[serde(deserialize_with = "parse_box_answer")]
        answer: BoxAnswer,
    },
    #[serde(rename = "nation.back")]
    NationBack,
    // GST-101, GST-102
    #[serde(rename = "select.move_left")]
    SelectMoveLeft,
    #[serde(rename = "select.move_right")]
    SelectMoveRight,
    #[serde(rename = "select.move")]
    SelectMove { slot: u8 },
    #[serde(rename = "select.skip_path")]
    SelectSkipPath,
    #[serde(rename = "select.start")]
    SelectStart,
    #[serde(rename = "select.start_empty")]
    SelectStartEmpty,
    #[serde(rename = "select.create")]
    SelectCreate,
    #[serde(rename = "select.delete")]
    SelectDelete,
    #[serde(rename = "select.back")]
    SelectBack,
    #[serde(rename = "select.exit")]
    SelectExit,
    // GST-115, GST-117, GST-119, GST-121
    #[serde(rename = "create.cancel")]
    CreateCancel,
    #[serde(rename = "create.choose_race")]
    CreateChooseRace { race: u16 },
    #[serde(rename = "create.choose_class")]
    CreateChooseClass { class: u16 },
    #[serde(rename = "create.spend_point")]
    CreateSpendPoint { stat: u16 },
    #[serde(rename = "create.return_point")]
    CreateReturnPoint { stat: u16 },
    #[serde(rename = "create.previous_face")]
    CreatePreviousFace,
    #[serde(rename = "create.next_face")]
    CreateNextFace,
    #[serde(rename = "create.previous_hair")]
    CreatePreviousHair,
    #[serde(rename = "create.next_hair")]
    CreateNextHair,
    #[serde(rename = "create.set_name")]
    CreateSetName { name: String },
    #[serde(rename = "create.set")]
    CreateSet {
        race: u16,
        class: u16,
        face: u16,
        hair: u16,
        points: Vec<StatPoints>,
        name: String,
    },
    #[serde(rename = "create.submit")]
    CreateSubmit,
    // GST-130
    #[serde(rename = "rename.dismiss")]
    RenameDismiss,
    #[serde(rename = "rename.submit")]
    RenameSubmit { name: String },
    #[serde(rename = "rename.cancel")]
    RenameCancel,
    // GST-141
    #[serde(rename = "handover.skip")]
    HandoverSkip,
    // GST-165
    #[serde(rename = "exit_menu.open", alias = "exit", alias = "window:exit_menu")]
    ExitMenuOpen,
    #[serde(rename = "exit_menu.return_to_character_select")]
    ExitMenuReturnToCharacterSelect,
    #[serde(rename = "exit_menu.logout")]
    ExitMenuLogout,
    #[serde(rename = "exit_menu.options")]
    ExitMenuOptions,
    #[serde(rename = "exit_menu.cancel")]
    ExitMenuCancel,
    // GST-015, GST-131, GST-196
    #[serde(rename = "box.answer")]
    BoxAnswer {
        role: String,
        #[serde(deserialize_with = "parse_box_answer")]
        answer: BoxAnswer,
        text: Option<String>,
    },
}

/// Direction of keyboard navigation through groups or worlds (GST-057).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
}

/// Edge reached by the world list's page keys (GST-057).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListEdge {
    First,
    Last,
}

use cs_profile::engine::front::MessageBehaviour;

use super::{FrontRuntime, Screen};

impl FrontRuntime {
    /// Applies a named action at F5. Queued actions run after the screen change and network
    /// dispatch for the frame. A false result means the active screen did not accept it.
    pub fn dispatch(&mut self, action: ScreenAction) -> bool {
        let accepted = self.dispatch_action(action);
        #[cfg(feature = "dev")]
        if accepted {
            self.capture_action_tick = Some(self.time.number);
        }
        accepted
    }

    fn dispatch_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        if self.pending_screen.is_some() || self.exit_code.is_some() {
            return false;
        }
        let disabled_screen_key =
            !self.ui_enabled && matches!(action, SplashSkip | SelectSkipPath | HandoverSkip);
        if !self.ui_enabled && !disabled_screen_key {
            return false;
        }
        if let BoxAnswer { role, answer, text } = action {
            return self.answer(&role, answer, text);
        }
        // A named action follows the same modal path as the corresponding controls.
        if !self.boxes.is_empty()
            && !matches!(
                action,
                LoginQuit | NationConfirm { .. } | HandoverSkip | ExitMenuOpen
            )
            && !disabled_screen_key
        {
            return false;
        }
        if self.screen == Screen::CharacterSelect && self.create.is_some() {
            return self.create_pending.is_none() && self.create_action(action);
        }
        match (self.screen, action) {
            (Screen::Splash, action @ (SplashSkip | SplashClick)) => {
                return self.skip_splash(action == SplashClick);
            }
            (Screen::Login, LoginQuit) => self.quit(),
            (
                Screen::Login,
                action
                @ (LoginSubmit { .. } | LoginRegister { .. } | LoginOptions | LoginHomepage | LoginTab),
            ) => return self.login_action(action),
            (Screen::Login, NoticeClose) => return self.close_notice(),
            (
                Screen::Login,
                action @ (WorldListSelectGroup { .. }
                | WorldListSelectWorld { .. }
                | WorldListConnect { .. }
                | WorldListConnectButton
                | WorldListMove { .. }
                | WorldListOpenGroup
                | WorldListCloseGroup
                | WorldListJump { .. }
                | WorldListWheel { .. }
                | WorldListEnter),
            ) => return self.world_action(action),
            (Screen::NationSelect, NationChoose { nation }) => return self.choose_nation(nation),
            (Screen::NationSelect, NationConfirm { answer }) => return self.confirm_nation(answer),
            (Screen::NationSelect, NationBack) if self.pending_nation.is_none() => self.back_to_login(),
            (
                Screen::CharacterSelect,
                action @ (SelectMoveLeft
                | SelectMoveRight
                | SelectMove { .. }
                | SelectSkipPath
                | SelectStart
                | SelectStartEmpty
                | SelectCreate
                | SelectDelete
                | SelectBack
                | SelectExit),
            ) => return self.select_action(action),
            (Screen::CharacterSelect, action @ (RenameDismiss | RenameCancel | RenameSubmit { .. })) => {
                return self.rename_action(action);
            }
            (Screen::CharacterSelect, HandoverSkip) => return self.skip_handover(),
            (
                Screen::World,
                action @ (ExitMenuOpen
                | ExitMenuCancel
                | ExitMenuOptions
                | ExitMenuReturnToCharacterSelect
                | ExitMenuLogout),
            ) => return self.exit_menu_action(action),
            _ => return false,
        }
        true
    }

    fn answer(&mut self, role: &str, answer: BoxAnswer, text: Option<String>) -> bool {
        let Some(posted) = self.boxes.iter().rev().find(|box_| box_.role == role) else {
            return false;
        };
        if !posted.accepts(answer) {
            return false;
        }
        let behaviour = posted.behaviour;
        self.close_box(role);
        if self.skill_reset_box_answer(role, answer)
            || self.item_search_answer(role, answer, text.as_deref())
            || self.item_box_answer(role, answer)
            || self.nqp_service_box(role, answer)
            || self.party_box_answer(role, answer)
            || self.clan_box_answer(role, answer)
            || self.cloak_box_answer(role, answer)
            || self.war_competition_answer(role, answer, text.as_deref())
        {
            return true;
        }
        if role == "controls.interact" {
            self.answer_interact(answer);
            return true;
        }
        if role == super::screens::loading::ZONE_LOAD_FAILED {
            self.leave_failed_zone();
            return true;
        }
        if self.hud_answer(role, answer) {
            return true;
        }
        if self.settings.answer(
            role,
            answer,
            &super::SettingsStrings::new(&self.content, &self.options.language),
        ) {
            return true;
        }
        if !matches!(answer, BoxAnswer::Ok | BoxAnswer::Yes) {
            match behaviour {
                MessageBehaviour::RetryLogin => self.answer_retry(false),
                MessageBehaviour::ConfirmNation => {
                    self.confirm_nation(answer);
                }
                MessageBehaviour::DeleteCharacter => self.answer_delete(false, String::new()),
                _ => {}
            }
            return true;
        }
        match behaviour {
            MessageBehaviour::Quit => self.quit(),
            MessageBehaviour::Options => self.open_options("options"),
            MessageBehaviour::RetryLogin => self.answer_retry(true),
            MessageBehaviour::ConfirmNation => {
                self.confirm_nation(answer);
            }
            MessageBehaviour::DeleteCharacter => self.answer_delete(true, text.unwrap_or_default()),
            _ => {}
        }
        true
    }
}

fn parse_box_answer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BoxAnswer, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Answer {
        Ok,
        Yes,
        No,
        Cancel,
    }
    Ok(match <Answer as serde::Deserialize>::deserialize(deserializer)? {
        Answer::Ok => BoxAnswer::Ok,
        Answer::Yes => BoxAnswer::Yes,
        Answer::No => BoxAnswer::No,
        Answer::Cancel => BoxAnswer::Cancel,
    })
}
