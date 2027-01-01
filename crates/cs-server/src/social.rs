//! World-scoped friends, block preferences and mail.

mod settings;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use cs_formats::strings::player::TextLimits;
use cs_proto::{
    FriendEntry, FriendStatus, LetterHead, LetterItem, MailNotify, ServerMessage, SocialAction, SocialCode,
    SocialResult,
};
use cs_script::Value;
use cs_storage::social::{
    Contact, ContactList, Letter, LetterKind, MailSend, MailboxStatus, Refusal, Request, Response,
};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{CharId, Character, GmLevel, StorageHandle, StorageReply, WorldId, ZoneId};

use crate::clans::api::{ClanError, SystemLetter, SystemLetterKind};
use crate::world::Stats;
use crate::zone::{
    Simulation, ZoneSession,
    rules::{self, Rules},
};

pub(crate) use settings::{Rooms, Settings};

#[derive(Debug)]
pub(crate) struct Social {
    pub(crate) settings: Arc<Settings>,
    pub(crate) world: WorldId,
    storage: Weak<StorageHandle>,
    simulation: OnceLock<Weak<Simulation>>,
    stats: Arc<Stats>,
    rules: Rules,
    friends: Mutex<Friends>,
    /// REF-020A (Q-1824): mailbox capacities a capture replay set per character, in place of the `mail_capacity` rule.
    #[cfg(feature = "test-hooks")]
    replay_capacity: Mutex<BTreeMap<CharId, u16>>,
}

/// A letter's receiver as [`Social::mail_recipient`] found it for CSS-110's checks.
pub(crate) struct MailRecipient {
    pub(crate) character: Character,
    pub(crate) view: Option<Value>,
    /// The letters its mailbox holds, counted against its capacity (`mailbox_full`).
    pub(crate) letters: u16,
    /// Its block list counts the sender (`not_allowed`, CSS-101).
    pub(crate) blocks_sender: bool,
}

pub(crate) struct Entry {
    pub(crate) friends: Option<Vec<Contact>>,
    pub(crate) blocks: Option<Vec<Contact>>,
    pub(crate) mailbox: Option<MailboxStatus>,
}

#[derive(Debug, Default)]
struct Friends {
    online: BTreeMap<CharId, Online>,
    followers: BTreeMap<CharId, BTreeSet<CharId>>,
}

#[derive(Debug)]
struct Online {
    session: ZoneSession,
    contacts: Vec<Contact>,
    stamp: (ZoneId, u16, bool),
}

impl Social {
    pub(crate) fn new(
        world: WorldId,
        settings: Arc<Settings>,
        storage: &Arc<StorageHandle>,
        stats: Arc<Stats>,
        source: &crate::content::RuleSource,
    ) -> Result<Self, cs_script::LoadError> {
        Ok(Self {
            world,
            settings,
            storage: Arc::downgrade(storage),
            simulation: OnceLock::new(),
            stats,
            rules: Rules::new(source)?,
            friends: Mutex::default(),
            #[cfg(feature = "test-hooks")]
            replay_capacity: Mutex::default(),
        })
    }

    pub(crate) fn submit(
        &self,
        request: Request,
    ) -> Result<StorageReply<WorldResponse>, cs_storage::EnqueueError> {
        self.storage
            .upgrade()
            .ok_or(cs_storage::EnqueueError::Closed)?
            .world_request(WorldRequest::Social(Box::new(request)))
    }

    pub(crate) async fn read(&self, request: Request) -> Option<Response> {
        match self.submit(request).ok()?.await {
            Ok(WorldResponse::Social(response)) => Some(response),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(world = self.world, %error, "social storage request failed");
                None
            }
        }
    }

    fn friends(&self) -> MutexGuard<'_, Friends> {
        self.friends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn entered(&self, session: &ZoneSession, contacts: Vec<Contact>, party: bool) {
        let mut friends = self.friends();
        let state = session.state.borrow();
        let stamp = (state.zone, state.level, party);
        drop(state);
        let id = session.char_id;
        friends.online.insert(
            id,
            Online {
                session: session.clone(),
                contacts: Vec::new(),
                stamp,
            },
        );
        friends.set_contacts(id, contacts);
        friends.push(id, &session.name(), None, true, party, false);
    }

    pub(crate) fn update(&self, session: &ZoneSession, zone: ZoneId, level: u16, party: bool) {
        let mut friends = self.friends();
        let Some(online) = friends.online.get_mut(&session.char_id) else {
            return;
        };
        let stamp = (zone, level, party);
        if online.session.entity == session.entity && online.stamp != stamp {
            online.stamp = stamp;
            friends.push(session.char_id, &session.name(), None, true, party, false);
        }
    }

    /// CSS-176: the friend index entries that still hold `id` as an online character or as a follower.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn retained_for_test(&self, id: CharId) -> Vec<&'static str> {
        let friends = self.friends();
        [
            ("friends online", friends.online.contains_key(&id)),
            (
                "friend reverse index",
                friends
                    .followers
                    .values()
                    .any(|followers| followers.contains(&id)),
            ),
        ]
        .into_iter()
        .filter_map(|(name, held)| held.then_some(name))
        .collect()
    }

    pub(crate) fn departed(&self, session: &ZoneSession) {
        let mut friends = self.friends();
        let id = session.char_id;
        if friends
            .online
            .get(&id)
            .is_some_and(|online| online.session.entity == session.entity)
        {
            friends.set_contacts(id, Vec::new());
            friends.online.remove(&id);
            friends.push(id, &session.name(), None, false, false, false);
        }
    }

    pub(crate) fn contact_changed(
        &self,
        owner: &ZoneSession,
        contact: Contact,
        contacts: Vec<Contact>,
        added: bool,
    ) {
        let mut friends = self.friends();
        friends.set_contacts(owner.char_id, contacts);
        let (online, party) = friends.flags(contact.id);
        owner.send_clan(status(
            contact.name,
            None,
            added && online,
            added && party,
            !added,
        ));
    }

    pub(crate) fn friend_list(&self, owner: CharId) -> Vec<FriendEntry> {
        let friends = self.friends();
        let Some(online) = friends.online.get(&owner) else {
            return Vec::new();
        };
        let mut list: Vec<_> = online
            .contacts
            .iter()
            .map(|contact| {
                let (online, party) = friends.flags(contact.id);
                FriendEntry {
                    name: contact.name.clone(),
                    online,
                    party,
                }
            })
            .collect();
        list.sort_by_cached_key(|entry| cs_storage::fold_name(&entry.name));
        list
    }

    pub(crate) fn renamed(&self, id: CharId, name: &str) {
        let mut friends = self.friends();
        let Some(followers) = friends.followers.get(&id).cloned() else {
            return;
        };
        let (online, party) = friends.flags(id);
        for follower in followers {
            if let Some(watcher) = friends.online.get_mut(&follower)
                && let Some(contact) = watcher.contacts.iter_mut().find(|contact| contact.id == id)
                && contact.name != name
            {
                let old = std::mem::replace(&mut contact.name, name.to_owned());
                watcher
                    .session
                    .send_clan(status(name.to_owned(), Some(old), online, party, false));
            }
        }
    }

    pub(crate) fn deleted(&self, id: CharId) {
        let mut friends = self.friends();
        let Some(followers) = friends.followers.remove(&id) else {
            return;
        };
        for follower in followers {
            if let Some(online) = friends.online.get_mut(&follower)
                && let Some(index) = online.contacts.iter().position(|contact| contact.id == id)
            {
                let contact = online.contacts.remove(index);
                online
                    .session
                    .send_clan(status(contact.name, None, false, false, true));
            }
        }
    }

    pub(crate) fn session(&self, id: CharId) -> Option<ZoneSession> {
        self.friends().online.get(&id).map(|o| o.session.clone())
    }

    pub(crate) async fn character(&self, id: CharId) -> Option<Character> {
        let store = self.storage.upgrade()?;
        let mut character = store.load_character(id).ok()?.await.ok()??;
        if character.world != self.world || character.is_deleted() {
            return None;
        }
        self.apply_live(&mut character);
        Some(character)
    }

    fn apply_live(&self, character: &mut Character) {
        if let Some(session) = self.session(character.id) {
            character.state = session.state.borrow().clone();
        }
    }

    async fn character_view(&self, character: &Character) -> Option<Value> {
        let session = self.session(character.id);
        if let Some(simulation) = self.simulation.get().and_then(Weak::upgrade)
            && let Some(zone) = session.as_ref().and_then(ZoneSession::resident_key)
            && let Some(handle) = simulation.zone_at(self.world, zone)
            && let Some(view) = handle.party_rule_view(character.id).await
        {
            return Some(view);
        }
        let id = session.as_ref().map_or(0, |s| s.entity);
        let gm = session.as_ref().map_or(GmLevel::Player, ZoneSession::gm_level);
        let view = self
            .stats
            .live_view(character, id, None, 0, &self.rules, &Default::default())
            .ok()?;
        Some(rules::player_view(character, &view.spawn, &view.rule_stats, gm, "standing").value())
    }

    /// CSS-110: the receiver named by `lookup` (`not_found`), with what the checks after `self` need
    /// before the item checks: the receiver's rule view when `with_view`, the letters its mailbox holds
    /// (`mailbox_full`) and whether the first `blocks_max` entries of its block list hold `sender`
    /// (`not_allowed`). The send's transaction checks the mailbox and the block list again.
    pub(crate) async fn mail_recipient(
        &self,
        lookup: StorageReply<Option<Character>>,
        with_view: bool,
        sender: CharId,
        blocks_max: u16,
    ) -> Result<MailRecipient, SocialCode> {
        let character = lookup
            .await
            .map_err(|error| {
                tracing::warn!(%error, "mail receiver lookup failed");
                SocialCode::Other
            })?
            .ok_or(SocialCode::NotFound)?;
        let (character, view) = if with_view {
            let character = self.character(character.id).await.ok_or(SocialCode::NotFound)?;
            let view = self.character_view(&character).await;
            (character, view)
        } else {
            (character, None)
        };
        let mut recipient = MailRecipient {
            character,
            view,
            letters: 0,
            blocks_sender: false,
        };
        // `not_found` and `self` answer before these checks; the commit makes them.
        if recipient.character.is_deleted() || recipient.character.id == sender {
            return Ok(recipient);
        }
        let receiver = recipient.character.id;
        recipient.letters = match self.read(Request::MailboxCount(receiver)).await {
            Some(Response::MailboxCount(mailbox)) => mailbox.letters,
            _ => return Err(SocialCode::Other),
        };
        if blocks_max > 0 {
            recipient.blocks_sender = match self
                .read(Request::Contacts(receiver, ContactList::Blocks, blocks_max))
                .await
            {
                Some(Response::Contacts(blocks)) => blocks.iter().any(|contact| contact.id == sender),
                _ => return Err(SocialCode::Other),
            };
        }
        Ok(recipient)
    }

    pub(crate) async fn entry(&self, id: CharId, first: bool) -> Entry {
        let friends = if first {
            match self
                .read(Request::Contacts(
                    id,
                    ContactList::Friends,
                    self.settings.friends_max,
                ))
                .await
            {
                Some(Response::Contacts(contacts)) => Some(contacts),
                _ => Some(Vec::new()),
            }
        } else {
            None
        };
        let blocks = if self.settings.blocks_max > 0 {
            match self
                .read(Request::Contacts(
                    id,
                    ContactList::Blocks,
                    self.settings.blocks_max,
                ))
                .await
            {
                Some(Response::Contacts(contacts)) => Some(contacts),
                _ => None,
            }
        } else {
            None
        };
        let mailbox = match self.read(Request::MailboxCount(id)).await {
            Some(Response::MailboxCount(mailbox)) => Some(mailbox),
            _ => None,
        };
        Entry {
            friends,
            blocks,
            mailbox,
        }
    }

    pub(crate) fn custom_capacity(&self) -> bool {
        self.rules.is_scripted("mail_capacity")
    }

    /// REF-020A (Q-1824): sets (or with `None` clears) the mailbox capacity a capture replay gives `id`.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_replay_capacity(&self, id: CharId, capacity: Option<u16>) {
        let mut capacities = self
            .replay_capacity
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match capacity {
            Some(capacity) => capacities.insert(id, capacity),
            None => capacities.remove(&id),
        };
    }

    /// REF-020A (Q-1824): the mailbox capacity a capture replay gave `id`, if any.
    pub(crate) fn replay_capacity(&self, id: CharId) -> Option<u16> {
        #[cfg(feature = "test-hooks")]
        {
            self.replay_capacity
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&id)
                .copied()
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            let _ = id;
            None
        }
    }

    pub(crate) fn capacity(&self, view: Option<&Value>) -> u16 {
        mail_capacity(&self.rules, view, self.settings.mail.capacity)
    }

    pub(crate) fn notify(&self, owner: &ZoneSession, mailbox: MailboxStatus, capacity: u16, arrived: bool) {
        owner.send_clan(ServerMessage::MailNotify(MailNotify {
            unread: mailbox.unread,
            letters: mailbox.letters,
            capacity,
            arrived,
        }));
    }

    pub(crate) async fn changed(&self, id: CharId, arrived: bool) {
        let Some(owner) = self.session(id) else { return };
        let Some(Response::Mailbox(letters)) = self.read(Request::Mailbox(id)).await else {
            return;
        };
        let view = match self.character(id).await {
            Some(character) => self.character_view(&character).await,
            None => None,
        };
        self.notify(
            &owner,
            MailboxStatus::from_letters(&letters),
            self.capacity(view.as_ref()),
            arrived,
        );
    }

    pub(crate) async fn send_system(&self, request: SystemLetter) -> Result<u64, ClanError> {
        let fail = ClanError::Refused;
        let subject = clean(&request.subject, false);
        let text = clean(&request.text, true);
        if subject.len() > self.settings.mail.subject || text.len() > self.settings.mail.text {
            return Err(fail(SocialCode::TooLong));
        }
        let receiver = self
            .character(request.receiver)
            .await
            .ok_or(fail(SocialCode::NotFound))?;
        let view = self.character_view(&receiver).await;
        let now = crate::login::now();
        let request = Request::Send(MailSend {
            letter: Letter {
                id: 0,
                receiver: request.receiver,
                sender: None,
                sender_name: clean(&request.sender_name, false),
                kind: match request.kind {
                    SystemLetterKind::System => LetterKind::System,
                    SystemLetterKind::Notice => LetterKind::Notice,
                },
                subject,
                text,
                money: request.money,
                item: request.item,
                sent: now,
                read: false,
                expires: now.saturating_add(self.settings.mail.system_age),
            },
            world: self.world,
            capacity: self.capacity(view.as_ref()),
            system_over_capacity: self.settings.mail.system_over_capacity,
            blocks_max: 0,
            daily_max: 0,
            payment: None,
        });
        match self.read(request).await {
            Some(Response::Sent(id, arrived, mailbox)) => {
                if arrived && let Some(session) = self.session(receiver.id) {
                    self.notify(&session, mailbox, self.capacity(view.as_ref()), true);
                }
                Ok(id)
            }
            Some(Response::Refused(code)) => Err(fail(refusal(code))),
            _ => Err(fail(SocialCode::Other)),
        }
    }

    pub(crate) fn start_expiry(service: &Arc<Self>, simulation: &Arc<Simulation>) {
        let _ = service.simulation.set(Arc::downgrade(simulation));
        let service = Arc::downgrade(service);
        tokio::spawn(async move {
            let mut next = tokio::time::interval(Duration::from_secs(600));
            let mut failing = false;
            // Clean up on startup and once per interval thereafter.
            loop {
                next.tick().await;
                let Some(service) = service.upgrade() else { break };
                let result = if service.storage.strong_count() == 0 {
                    None
                } else {
                    Some(service.expire(crate::login::now()).await.map(drop))
                };
                match expiry_step(result, &mut failing) {
                    ExpiryStep::Stop => break,
                    ExpiryStep::Warn(code) => {
                        tracing::warn!(?code, world = service.world, "mail expiry failed");
                    }
                    ExpiryStep::Quiet => {}
                }
            }
        });
    }

    pub(crate) async fn expire(&self, now: i64) -> Result<usize, SocialCode> {
        let mut count = 0;
        loop {
            let Some(Response::Mailbox(letters)) = self.read(Request::Expiring(self.world, now)).await else {
                return Err(SocialCode::Other);
            };
            if letters.is_empty() {
                return Ok(count);
            }
            for letter in letters {
                let view = match letter.sender {
                    Some(sender) if !letter.read && letter.kind == LetterKind::Player => {
                        match self.character(sender).await {
                            Some(character) => self.character_view(&character).await,
                            None => None,
                        }
                    }
                    _ => None,
                };
                let request = Request::Expire {
                    letter,
                    now,
                    returned_until: now.saturating_add(self.settings.mail.returned_age),
                    capacity: self.capacity(view.as_ref()),
                };
                let Some(Response::Expired(changed)) = self.read(request).await else {
                    return Err(SocialCode::Other);
                };
                count += 1;
                for (id, arrived) in changed {
                    self.changed(id, arrived).await;
                }
            }
        }
    }
}

pub(crate) fn mail_capacity(rules: &Rules, view: Option<&Value>, default: u16) -> u16 {
    view.and_then(|view| rules.call_override("mail_capacity", &[character_record(view)]))
        .and_then(|value| integer(&value, "capacity"))
        .and_then(|n| u16::try_from(n).ok().filter(|n| (1..=200).contains(n)))
        .unwrap_or(default)
}

impl Friends {
    fn flags(&self, id: CharId) -> (bool, bool) {
        self.online.get(&id).map_or((false, false), |o| (true, o.stamp.2))
    }

    fn set_contacts(&mut self, id: CharId, contacts: Vec<Contact>) {
        let Some(online) = self.online.get_mut(&id) else {
            return;
        };
        for old in std::mem::replace(&mut online.contacts, contacts) {
            if let Some(followers) = self.followers.get_mut(&old.id) {
                followers.remove(&id);
                if followers.is_empty() {
                    self.followers.remove(&old.id);
                }
            }
        }
        for contact in &online.contacts {
            self.followers.entry(contact.id).or_default().insert(id);
        }
    }

    fn push(&self, id: CharId, name: &str, old_name: Option<&str>, online: bool, party: bool, removed: bool) {
        if let Some(followers) = self.followers.get(&id) {
            for follower in followers.iter().filter_map(|id| self.online.get(id)) {
                follower.session.send_clan(status(
                    name.to_owned(),
                    old_name.map(str::to_owned),
                    online,
                    party,
                    removed,
                ));
            }
        }
    }
}

fn status(name: String, old_name: Option<String>, online: bool, party: bool, removed: bool) -> ServerMessage {
    ServerMessage::FriendStatus(FriendStatus {
        name,
        old_name,
        online,
        party,
        removed,
    })
}

pub(crate) fn refusal(code: Refusal) -> SocialCode {
    match code {
        Refusal::NotFound => SocialCode::NotFound,
        Refusal::SelfTarget => SocialCode::SelfTarget,
        Refusal::Duplicate => SocialCode::Duplicate,
        Refusal::OtherNation => SocialCode::OtherNation,
        Refusal::Limit => SocialCode::Limit,
        Refusal::Unavailable => SocialCode::Unavailable,
        Refusal::MailboxFull => SocialCode::MailboxFull,
        Refusal::NotAllowed => SocialCode::NotAllowed,
        Refusal::TooSoon => SocialCode::TooSoon,
        Refusal::Stale => SocialCode::Stale,
    }
}

pub(crate) fn result(action: SocialAction, code: SocialCode, ids: Vec<u64>) -> ServerMessage {
    named_result(action, code, None, None, ids)
}

/// A `SocialResult` with its `name` and `amount`: MSG-053 (Q-2485), an `ok` result repeats the
/// character or clan the request named, in its stored spelling, and the amount paid or given.
pub(crate) fn named_result(
    action: SocialAction,
    code: SocialCode,
    name: Option<String>,
    amount: Option<u64>,
    ids: Vec<u64>,
) -> ServerMessage {
    ServerMessage::SocialResult(SocialResult {
        action,
        code,
        name,
        amount,
        ids,
        detail: None,
    })
}

pub(crate) fn clean(text: &str, allow_line_breaks: bool) -> String {
    TextLimits {
        max_bytes: usize::MAX,
        max_graphemes: usize::MAX,
        allow_line_breaks,
    }
    .sanitize(text)
}

pub(crate) fn integer(value: &Value, field: &str) -> Option<u64> {
    let integer = value
        .field(field)
        .and_then(|value| value.as_int())
        .or_else(|| value.as_int())?;
    u64::try_from(integer).ok()
}

/// The shared postage and server capacity rules take a character record. The
/// zone also uses the richer WLD-110 entity view for the mail-allowed rule.
pub(crate) fn character_record(view: &Value) -> Value {
    use cs_profile::rules::{RuleType, engine_rule};
    let fields = engine_rule("mail_capacity")
        .and_then(|signature| signature.inputs.first())
        .and_then(|input| match &input.ty {
            RuleType::Record { fields } => Some(fields.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    Value::record(
        fields
            .iter()
            .filter_map(|field| Some((field.name.as_str(), view.field(&field.name)?))),
    )
}

pub(crate) fn head(letter: &Letter) -> LetterHead {
    use cs_proto::LetterKind as Kind;
    LetterHead {
        id: letter.id,
        kind: match letter.kind {
            LetterKind::Player => Kind::Player,
            LetterKind::System => Kind::System,
            LetterKind::Notice => Kind::Notice,
            LetterKind::Returned => Kind::Returned,
        },
        from: if matches!(letter.kind, LetterKind::Player | LetterKind::Returned) {
            letter.sender_name.clone()
        } else {
            String::new()
        },
        subject: letter.subject.clone(),
        sent: letter.sent.max(0) as u64,
        expires: letter.expires.max(0) as u64,
        read: letter.read,
        money: letter.money,
        item: letter.item.as_ref().map(|item| LetterItem {
            item: item.item,
            count: item.count,
        }),
    }
}

/// What the mail expiry loop does after one pass (`result`: `None` when storage is gone).
#[derive(Debug, PartialEq, Eq)]
enum ExpiryStep {
    /// Storage is gone (the world is shutting down): the loop ends.
    Stop,
    /// The first failure of a run of failures: warn once.
    Warn(SocialCode),
    /// A pass that worked, or a failure already warned about.
    Quiet,
}

/// A failed pass warns only when the one before it worked, so a storage that keeps refusing (or a
/// clock that runs ahead, as in a replay) logs one line, not one per interval; the loop stops once
/// storage is gone instead of warning on every tick until the service itself is dropped.
fn expiry_step(result: Option<Result<(), SocialCode>>, failing: &mut bool) -> ExpiryStep {
    match result {
        None => ExpiryStep::Stop,
        Some(Ok(())) => {
            *failing = false;
            ExpiryStep::Quiet
        }
        Some(Err(code)) if !*failing => {
            *failing = true;
            ExpiryStep::Warn(code)
        }
        Some(Err(_)) => ExpiryStep::Quiet,
    }
}

#[cfg(test)]
mod expiry_tests {
    use super::{ExpiryStep, SocialCode, expiry_step};

    /// CSS-114 (expiry and return): a run of failed passes warns once, a pass that works ends the run,
    /// and the loop stops once storage is gone.
    #[test]
    fn css_114_mail_expiry_warns_once_per_run_of_failures_and_stops_without_storage() {
        let mut failing = false;
        assert_eq!(expiry_step(Some(Ok(())), &mut failing), ExpiryStep::Quiet);
        assert_eq!(
            expiry_step(Some(Err(SocialCode::Other)), &mut failing),
            ExpiryStep::Warn(SocialCode::Other)
        );
        for _ in 0..3 {
            assert_eq!(
                expiry_step(Some(Err(SocialCode::Other)), &mut failing),
                ExpiryStep::Quiet
            );
        }
        assert_eq!(expiry_step(Some(Ok(())), &mut failing), ExpiryStep::Quiet);
        assert_eq!(
            expiry_step(Some(Err(SocialCode::Other)), &mut failing),
            ExpiryStep::Warn(SocialCode::Other)
        );
        assert_eq!(expiry_step(None, &mut failing), ExpiryStep::Stop);
    }
}
