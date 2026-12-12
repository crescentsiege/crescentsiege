//! Loopback player placements driven by normal client requests.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    time::Duration,
};

use cs_bot::{Bot, BotTls};
use cs_engine::assets::Result;
use cs_proto::{
    AllianceAnswer, ClientMessage, EnterWorld, ItemCode, PartyAnswer, Platform, Role, ServerMessage,
    SocialCode, TradePhase,
};
use cs_storage::CharId;
use tokio::sync::mpsc;

/// How long the replay waits for the server's answer to a placed player's request.
const ANSWER_WAIT: Duration = Duration::from_secs(10);

pub(super) struct SeededBot {
    pub placement: String,
    pub account: String,
    pub character: CharId,
    pub name: String,
    pub party: bool,
    pub goods: Vec<Goods>,
}

/// A bag stack seeded for a placed player's `trade_offer` events: the item, its place and its serial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Goods {
    pub item: u32,
    pub area: u8,
    pub index: u16,
    pub serial: u64,
}

/// What a placed player's connection task has seen, for the replay's requests to read.
struct Seen {
    trade: Mutex<TradePhase>,
    refusals: Mutex<Vec<String>>,
    /// Set while the placed player's clan is to accept the next alliance invitation (`alliance_join`).
    joins_alliance: AtomicBool,
}

pub(super) struct PlayerBot {
    pub name: String,
    pub character: CharId,
    pub party: bool,
    pub enter: EnterWorld,
    pub goods: Vec<Goods>,
    requests: mpsc::Sender<ClientMessage>,
    seen: Arc<Seen>,
    answers: tokio::sync::Mutex<mpsc::UnboundedReceiver<ServerMessage>>,
    seq: AtomicU16,
}

impl PlayerBot {
    pub fn send(&self, message: ClientMessage) -> Result<()> {
        self.requests.try_send(message)?;
        Ok(())
    }

    /// The placed player's trade state, as the server last sent it.
    pub fn trade_phase(&self) -> TradePhase {
        *self.seen.trade.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new sequence number for an item request.
    pub fn next_seq(&self) -> u16 {
        self.seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    /// The server's refusals of the placed player's requests since the last call, oldest first.
    pub fn refusals(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.refusals.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Drops the answers that arrived before the request the replay is about to make.
    pub async fn drain(&self) {
        let mut answers = self.answers.lock().await;
        while answers.try_recv().is_ok() {}
    }

    /// Makes the placed player's clan accept the next alliance invitation it gets, as its chief's client would.
    pub async fn accept_next_alliance(&self) {
        self.drain().await;
        self.seen.joins_alliance.store(true, Ordering::SeqCst);
    }

    /// Sends `message` and waits for the answer `answer` picks out (`None` skips a message).
    pub async fn request<T>(
        &self,
        message: ClientMessage,
        answer: impl FnMut(&ServerMessage) -> Option<Result<T>>,
    ) -> Result<T> {
        self.send(message)?;
        self.answer(answer).await
    }

    /// Waits for the answer `answer` picks out among the server's answers to this placed player.
    pub async fn answer<T>(&self, mut answer: impl FnMut(&ServerMessage) -> Option<Result<T>>) -> Result<T> {
        let mut answers = self.answers.lock().await;
        let waited = tokio::time::timeout(ANSWER_WAIT, async {
            while let Some(message) = answers.recv().await {
                if let Some(result) = answer(&message) {
                    return result;
                }
            }
            Err("the placed player's connection closed".into())
        })
        .await;
        waited.unwrap_or_else(|_| Err("the server did not answer the placed player".into()))
    }
}

/// The answers a request of the replay can wait for.
fn is_answer(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::TradeState(_)
            | ServerMessage::ItemResult(_)
            | ServerMessage::SocialResult(_)
            | ServerMessage::PartyRefused(_)
            | ServerMessage::RoomLine(_)
    )
}

/// The server's refusal of a placed player's request, described for the replay's report.
fn refusal(message: &ServerMessage) -> Option<String> {
    match message {
        ServerMessage::TradeState(state) => state.reason.map(|reason| format!("trade refused: {reason:?}")),
        ServerMessage::ItemResult(result) if result.code != ItemCode::Ok => {
            Some(format!("item request refused: {:?}", result.code))
        }
        ServerMessage::SocialResult(result) if result.code != SocialCode::Ok => {
            Some(format!("{:?} refused: {:?}", result.action, result.code))
        }
        ServerMessage::PartyRefused(refused) => Some(format!("party invitation refused: {:?}", refused.code)),
        _ => None,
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
        let (answered, answers) = mpsc::unbounded_channel();
        let seen = Arc::new(Seen {
            trade: Mutex::new(TradePhase::None),
            refusals: Mutex::new(Vec::new()),
            joins_alliance: AtomicBool::new(false),
        });
        let inviter = self.inviter.0;
        let accepts_party = seed.party;
        let actor = enter.entity;
        let watched = seen.clone();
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
                    incoming = bot.recv() => {
                        let Ok(message) = incoming else { return };
                        let reply = match &message {
                            ServerMessage::PartyInvited(invite) if accepts_party && invite.from == inviter => {
                                Some(ClientMessage::PartyAnswer(PartyAnswer {
                                    from: inviter, accept: true, blocked: false,
                                }))
                            }
                            ServerMessage::AllianceInvited(invite)
                                if watched.joins_alliance.swap(false, Ordering::SeqCst) =>
                            {
                                Some(ClientMessage::AllianceAnswer(AllianceAnswer {
                                    invite: invite.invite, accept: true,
                                }))
                            }
                            ServerMessage::AttackResult(result)
                                if result.attacker == actor && attack == Some(result.target) =>
                            {
                                attack = None;
                                if bot.attack_stop().is_err() {
                                    return;
                                }
                                None
                            }
                            ServerMessage::TradeState(state) => {
                                *watched.trade.lock().unwrap_or_else(PoisonError::into_inner) = state.state;
                                None
                            }
                            _ => None,
                        };
                        if let Some(reply) = reply
                            && bot.send(reply).is_err()
                        {
                            return;
                        }
                        if let Some(refused) = refusal(&message) {
                            watched.refusals.lock().unwrap_or_else(PoisonError::into_inner).push(refused);
                        }
                        if is_answer(&message) && answered.send(message).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        Ok(PlayerBot {
            name: seed.name,
            character: seed.character,
            party: seed.party,
            enter,
            goods: seed.goods,
            requests,
            seen,
            answers: tokio::sync::Mutex::new(answers),
            seq: AtomicU16::new(0),
        })
    }
}
