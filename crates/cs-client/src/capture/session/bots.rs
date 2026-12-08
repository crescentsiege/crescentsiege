//! Loopback player placements driven by normal client requests.

use std::{net::SocketAddr, time::Duration};

use cs_bot::{Bot, BotTls};
use cs_engine::assets::Result;
use cs_proto::{ClientMessage, EnterWorld, PartyAnswer, Platform, Role, ServerMessage};
use cs_storage::CharId;
use tokio::sync::mpsc;

pub(super) struct SeededBot {
    pub placement: String,
    pub account: String,
    pub character: CharId,
    pub name: String,
    pub party: bool,
}

pub(super) struct PlayerBot {
    pub name: String,
    pub character: CharId,
    pub party: bool,
    pub enter: EnterWorld,
    requests: mpsc::Sender<ClientMessage>,
}

impl PlayerBot {
    pub fn send(&self, message: ClientMessage) -> Result<()> {
        self.requests.try_send(message)?;
        Ok(())
    }
}

pub(super) struct Login<'a> {
    pub addr: SocketAddr,
    pub world_addr: SocketAddr,
    pub world: u16,
    pub realm: &'a str,
    pub tls: BotTls,
    pub secret: &'a str,
    pub inviter: CharId,
}

impl Login<'_> {
    pub async fn enter(&self, seed: SeededBot) -> Result<PlayerBot> {
        tokio::time::timeout(Duration::from_secs(20), self.connect(seed)).await?
    }

    async fn connect(&self, seed: SeededBot) -> Result<PlayerBot> {
        let mut login = Bot::connect(self.addr, "127.0.0.1", self.tls.clone()).await?;
        login
            .hello(Bot::hello_request(
                "capture",
                Platform::Other,
                self.realm,
                Role::Login,
            ))
            .await?
            .map_err(|error| format!("bot hello refused: {error:?}"))?;
        login
            .login(&seed.account, self.secret)
            .await?
            .map_err(|error| format!("bot login refused: {error:?}"))?;
        let ticket = login.select_server(self.world).await?;
        let mut bot = Bot::connect(self.world_addr, "127.0.0.1", self.tls.clone()).await?;
        bot.hello(Bot::hello_request(
            "capture",
            Platform::Other,
            self.realm,
            Role::World,
        ))
        .await?
        .map_err(|error| format!("bot world hello refused: {error:?}"))?;
        bot.ticket(&ticket.ticket).await?;
        let enter = bot.select_character(seed.character.0).await?;
        bot.zone_ready(enter.zone).await?;
        let (requests, mut pending) = mpsc::channel(32);
        let inviter = self.inviter.0;
        let accepts_party = seed.party;
        let actor = enter.entity;
        tokio::spawn(async move {
            let mut attack = None;
            loop {
                tokio::select! {
                    outgoing = pending.recv() => {
                        let Some(message) = outgoing else { return };
                        if let ClientMessage::AttackStart(request) = &message {
                            attack = Some(request.target);
                        }
                        if bot.send(message).is_err() {
                            return;
                        }
                    }
                    incoming = bot.recv() => match incoming {
                        Ok(ServerMessage::PartyInvited(invite)) if accepts_party && invite.from == inviter => {
                            if bot.send(ClientMessage::PartyAnswer(PartyAnswer {
                                from: inviter, accept: true, blocked: false,
                            })).is_err() {
                                return;
                            }
                        }
                        Ok(ServerMessage::AttackResult(result))
                            if result.attacker == actor && attack == Some(result.target) => {
                            attack = None;
                            if bot.attack_stop().is_err() {
                                return;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
            }
        });
        Ok(PlayerBot {
            name: seed.name,
            character: seed.character,
            party: seed.party,
            enter,
            requests,
        })
    }
}
