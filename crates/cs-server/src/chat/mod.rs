//! World chat and its character- and connection-scoped limits (WLD-040, LIM-013).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_formats::strings::player::TextLimits;
use cs_profile::{Profile, engine::fonts::TextField};
use cs_proto::{ChatChannel, ChatFail, ChatFailReason, ChatReceive, ChatSend, ChatSender, ServerMessage};
use cs_storage::{CharId, GmLevel, fold_name};
use tokio::time::Instant;

use crate::world::WorldContext;
use crate::zone::{ZoneHandle, ZoneSession};

const REPLY_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct Settings {
    text: TextLimits,
    say_range: f64,
    zone_shout: bool,
    shout_mp_percent: u8,
}

impl Settings {
    pub(crate) fn from_profile(profile: &Profile) -> Self {
        let max_bytes = profile.int("chat.max_bytes").unwrap_or(512) as usize;
        let mut text = TextField::Chat.limits(profile);
        text.max_bytes = text.max_bytes.min(max_bytes);
        Self {
            text,
            say_range: profile.float("chat.say_range").unwrap_or(0.0),
            zone_shout: profile.str("chat.shout_scope") != Some("interest"),
            shout_mp_percent: profile.int("chat.shout_mp_percent").unwrap_or(0) as u8,
        }
    }
}

pub(crate) struct WorldChat {
    limits: Mutex<CharacterLimits>,
    /// LIM-013: `[limits] chat_duplicate_window`; zero turns the duplicate check off (Q-1402).
    repeat_window: Duration,
}

#[derive(Default)]
struct CharacterLimits {
    mutes: HashMap<CharId, (Instant, Duration)>,
    recent: HashMap<CharId, VecDeque<ChatSend>>,
    expirations: VecDeque<(Instant, CharId)>,
}

impl WorldChat {
    pub(crate) fn new(repeat_window: Duration) -> Self {
        Self {
            limits: Mutex::default(),
            repeat_window,
        }
    }

    fn limits(&self) -> MutexGuard<'_, CharacterLimits> {
        self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn mute(&self, id: CharId, minutes: u32) {
        let mut state = self.limits();
        let now = Instant::now();
        state
            .mutes
            .retain(|_, (start, length)| now.duration_since(*start) < *length);
        if minutes == 0 {
            state.mutes.remove(&id);
        } else {
            state
                .mutes
                .insert(id, (now, Duration::from_secs(u64::from(minutes) * 60)));
        }
    }

    pub(crate) fn muted(&self, id: CharId) -> bool {
        self.limits()
            .mutes
            .get(&id)
            .is_some_and(|&(start, length)| start.elapsed() < length)
    }

    fn repeated(&self, id: CharId, line: &ChatSend) -> bool {
        if self.repeat_window.is_zero() {
            return false;
        }
        let mut state = self.limits();
        let now = Instant::now();
        while state
            .expirations
            .front()
            .is_some_and(|(when, _)| now.duration_since(*when) >= self.repeat_window)
        {
            if let Some((_, expired)) = state.expirations.pop_front()
                && let std::collections::hash_map::Entry::Occupied(mut entry) = state.recent.entry(expired)
            {
                entry.get_mut().pop_front();
                if entry.get().is_empty() {
                    entry.remove();
                }
            }
        }
        state
            .recent
            .get(&id)
            .is_some_and(|lines| lines.iter().any(|accepted| accepted == line))
    }

    fn accept(&self, id: CharId, line: ChatSend) {
        if self.repeat_window.is_zero() {
            return;
        }
        let mut state = self.limits();
        let now = Instant::now();
        state.expirations.push_back((now, id));
        state.recent.entry(id).or_default().push_back(line);
    }
}

#[derive(Default)]
pub(crate) struct RateReply(Option<Instant>);

impl RateReply {
    pub(crate) fn limited(&mut self, ctx: &WorldContext<'_>) -> bool {
        let now = Instant::now();
        if self
            .0
            .is_some_and(|last| now.duration_since(last) < REPLY_INTERVAL)
        {
            return true;
        }
        self.0 = Some(now);
        fail(ctx, ChatFailReason::RateLimited)
    }

    pub(crate) async fn send(
        &mut self,
        ctx: &WorldContext<'_>,
        caller: &ZoneSession,
        zone: &ZoneHandle,
        mut line: ChatSend,
    ) -> bool {
        use ChatChannel::{Alliance, Clan, Command, Gm, Nation, Party, Say, Shout, Stall, Whisper};

        if line.channel == Stall && !zone.stall_advert(caller.char_id, None).await.unwrap_or(false) {
            ctx.output.count_interaction_drop();
            return true;
        }
        let chat = &ctx.world.chat;
        let settings = &ctx.data.chat;
        if chat.muted(caller.char_id) {
            return fail(ctx, ChatFailReason::Muted);
        }
        let text = TextLimits {
            max_bytes: usize::MAX,
            max_graphemes: usize::MAX,
            ..settings.text
        }
        .sanitize(&line.text);
        if text.is_empty() {
            return true;
        }
        if text.len() > settings.text.max_bytes || settings.text.sanitize(&text) != text {
            return fail(ctx, ChatFailReason::TooLong);
        }
        let level = caller.gm_level();
        match line.channel {
            Gm if level < GmLevel::GameMaster => return fail(ctx, ChatFailReason::NoChannel),
            // Exhaustive on purpose: a channel added in a later minor version must be routed or refused here
            // (WLD-040) rather than reach the routing match's catch-all. Unknown wire values fail to decode.
            Alliance | Clan | Command | Gm | Nation | Party | Say | Shout | Stall | Whisper => {}
        }

        // Compare the accepted form, including NFC text and folded character names.
        let target = line.to.take();
        line.to = target
            .as_deref()
            .filter(|_| line.channel == Whisper)
            .map(fold_name);
        line.text = text;
        if chat.repeated(caller.char_id, &line) {
            return self.limited(ctx);
        }

        let world = ctx.world.config.id;
        let simulation = &ctx.data.simulation;
        let Some(source_zone) = caller.resident_zone() else {
            return true;
        };
        let nearby = zone
            .entities_in_interest(caller.char_id)
            .await
            .unwrap_or_default();
        let invisible = caller.invisible();
        let viewers: HashSet<_> = nearby
            .iter()
            .filter(|peer| !invisible || peer.gm_level > GmLevel::Player)
            .map(|peer| peer.char_id)
            .collect();
        let mut message = ChatReceive {
            channel: line.channel,
            from_id: Some(caller.entity),
            from: caller.name(),
            text: line.text.clone(),
            sender: Some(ChatSender {
                nation: caller.nation,
                // Use the same staff threshold as GM-002 notice.
                gm: level >= GmLevel::GameMaster,
            }),
            to: None,
        };

        match line.channel {
            Stall => {
                if zone
                    .stall_advert(caller.char_id, Some(message))
                    .await
                    .unwrap_or(false)
                {
                    chat.accept(caller.char_id, line);
                } else {
                    ctx.output.count_interaction_drop();
                }
                return true;
            }
            Command => {
                if !simulation
                    .wars
                    .command_chat(simulation, world, caller, &message, |id| viewers.contains(&id))
                {
                    return fail(ctx, ChatFailReason::NoChannel);
                }
            }
            Clan | Alliance => {
                if !simulation.clans(world).is_some_and(|clans| {
                    clans.chat(caller.char_id, source_zone, &message, |id| viewers.contains(&id))
                }) {
                    return fail(ctx, ChatFailReason::NoChannel);
                }
            }
            Party => {
                if !simulation.parties(world).is_some_and(|parties| {
                    parties.chat(caller.char_id, source_zone, &message, |id| viewers.contains(&id))
                }) {
                    return fail(ctx, ChatFailReason::NoChannel);
                }
            }
            Whisper => {
                let Some(target) = target
                    .as_deref()
                    .and_then(|name| simulation.session_by_name(world, name))
                else {
                    return fail(ctx, ChatFailReason::NoSuchPlayer);
                };
                if target.char_id != caller.char_id {
                    let mut copy = message.clone();
                    copy.from_id = viewers.contains(&target.char_id).then_some(caller.entity);
                    let blocks_max = simulation
                        .social(world)
                        .map_or(0, |social| usize::from(social.settings.blocks_max));
                    if let Err(reason) =
                        target.send_whisper(level, source_zone, caller.char_id, blocks_max, copy)
                    {
                        return match reason {
                            ChatFailReason::RateLimited => self.limited(ctx),
                            reason => fail(ctx, reason),
                        };
                    }
                } else if caller.blocks_whispers_from(level) {
                    return fail(ctx, ChatFailReason::Blocked);
                }
                message.to = Some(target.name());
            }
            Say | Shout if line.channel == Say || !settings.zone_shout => {
                if line.channel == Shout && !can_shout(zone, caller.char_id, settings).await {
                    return true;
                }
                let origin = caller.state.borrow().position;
                for peer in nearby {
                    if line.channel != Say
                        || settings.say_range == 0.0
                        || distance_squared(origin, peer.position) <= settings.say_range.powi(2)
                    {
                        let mut copy = message.clone();
                        copy.from_id =
                            (!invisible || peer.gm_level > GmLevel::Player).then_some(caller.entity);
                        peer.output.send(ServerMessage::ChatReceive(copy));
                    }
                }
            }
            Nation | Gm | Shout => {
                if line.channel == Shout && !can_shout(zone, caller.char_id, settings).await {
                    return true;
                }
                for peer in simulation.world_sessions(world) {
                    let recipient = match line.channel {
                        Nation => peer.nation == caller.nation,
                        Shout => peer.resident_zone() == Some(source_zone),
                        _ => true,
                    };
                    if peer.char_id != caller.char_id && recipient {
                        let mut copy = message.clone();
                        copy.from_id = (peer.resident_zone() == Some(source_zone)
                            && viewers.contains(&peer.char_id))
                        .then_some(caller.entity);
                        peer.send_if_resident(ServerMessage::ChatReceive(copy));
                    }
                }
            }
            _ => return true,
        }
        chat.accept(caller.char_id, line);
        ctx.send(ServerMessage::ChatReceive(message))
    }
}

async fn can_shout(zone: &ZoneHandle, caller: CharId, settings: &Settings) -> bool {
    settings.shout_mp_percent == 0
        || zone
            .spend_mp(caller, settings.shout_mp_percent)
            .await
            .unwrap_or(false)
}

// WLD-040 measures metres from the speaker, including height.
fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f64 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum()
}

fn fail(ctx: &WorldContext<'_>, reason: ChatFailReason) -> bool {
    ctx.send(ServerMessage::ChatFail(ChatFail { reason }))
}
