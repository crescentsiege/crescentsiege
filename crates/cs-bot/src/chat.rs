use cs_proto::{ChatSend, ClientMessage, GmCommand, WhisperBlock};

use crate::{Bot, BotError};

impl Bot {
    /// Send chat in the active world. Read its echo or failure using `recv`.
    pub fn send_chat(&self, chat: ChatSend) -> Result<(), BotError> {
        self.send(ClientMessage::ChatSend(chat))
    }

    /// Change this session's incoming-whisper preference.
    pub fn whisper_block(&self, blocked: bool) -> Result<(), BotError> {
        self.send(ClientMessage::WhisperBlock(WhisperBlock { blocked }))
    }

    /// Submit a GM command. It may yield world updates around its `GmResult`.
    pub fn gm_command(&self, line: &str) -> Result<(), BotError> {
        self.send(ClientMessage::GmCommand(GmCommand {
            line: line.to_owned(),
        }))
    }

    /// Submit the WAR-042 national-points adjustment for a character.
    pub fn gm_points(&self, name: &str, delta: i32) -> Result<(), BotError> {
        self.gm_command(&format!("points {name} {delta}"))
    }
}
