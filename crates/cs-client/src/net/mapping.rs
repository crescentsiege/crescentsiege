//! Translate between the generated wire types and the client's local messages.

use std::collections::HashMap;

use cs_formats::strings::StringId;
use cs_proto as p;

use crate::{
    front::{messages as f, session::SessionEvent},
    session::{helper, m10, m11, m13, messages as w, npc, scenes, social, war},
};

#[cfg(test)]
pub(crate) mod test_wire {
    use super::*;

    pub(crate) fn social(request: m11::ClientMessage) -> p::ClientMessage {
        m11_request(request)
    }

    pub(crate) fn world(request: w::ClientMessage) -> Option<p::ClientMessage> {
        world_request(request, &mut DroppedMessages::default())
    }

    pub(crate) fn received(message: p::ServerMessage) -> Option<SessionEvent> {
        super::received(f::SessionRole::World, message).unwrap()
    }
}

macro_rules! enum_from {
    ($from:path => $to:path { $($variant:ident),+ $(; $($source:ident => $target:ident),+)? $(,)? }) => {
        impl From<$from> for $to {
            fn from(value: $from) -> Self {
                use $from as Source;
                match value {
                    $(Source::$variant => Self::$variant,)+
                    $($(Source::$source => Self::$target,)+)?
                }
            }
        }
    };
}

enum_from!(p::ClanMethod => social::ClanMethod { Free, Auto });
enum_from!(social::ClanMethod => p::ClanMethod { Free, Auto });
enum_from!(p::ClanEventKind => social::ClanEventKind { Online, Offline, Joined, Left, Removed, Duty, Chief, Disbanded, Notice, Tier, PointsUsed, Symbol });
enum_from!(p::ClanRelationKind => social::ClanRelationKind { Alliance, War, Battle });
enum_from!(p::ClanWarKind => social::ClanWarKind { War, Battle });
enum_from!(social::ClanWarKind => p::ClanWarKind { War, Battle });
enum_from!(p::ClanWarPhase => social::ClanWarPhase { Pending, Begun, Ended, Withdrawn, Declined, Record });
enum_from!(p::ClanWarResult => social::ClanWarResult { Won, Lost, Draw });
enum_from!(p::LetterKind => social::LetterKind { Player, System, Notice, Returned });
enum_from!(p::RoomEventKind => social::RoomEventKind { Joined, Left, Kicked, Closed, PasswordSet, PasswordCleared });
enum_from!(p::NameChangeKind => social::NameChangeKind { Character, Clan });
enum_from!(p::NameChangeReason => social::NameChangeReason { Start, Taken, Invalid });
enum_from!(p::SocialCode => social::SocialCode { Ok, NotFound, Offline, Dead, OtherNation, AlreadyInClan, AlreadyAllied, NotInClan, NotMember, NoPermission, ClanFull, SelfTarget, Declined, WrongZone, WrongPlace, LevelTooLow, NotEnoughMoney, MoneyLimit, NameTaken, NameInvalid, TooLong, NameTooLong, TooSoon, Limit, Duplicate, TooFar, Busy, NotAllowed, TierTooLow, PointsTooLow, AmountTooHigh, AmountTooLow, NoTarget, InProgress, NotInProgress, Password, Full, MailboxFull, ItemNotAllowed, NoSpace, TooHeavy, Stale, PriceChanged, Expired, Unavailable, Other });
enum_from!(p::SocialAction => social::SocialAction { ClanCreate, ClanInvite, ClanJoin, ClanLeave, ClanRemove, ClanDuty, ClanDisband, ClanNotice, ClanTransfer, ClanDonate, ClanMethod, AllianceInvite, AllianceJoin, AllianceRemove, AllianceLeave, SymbolCheck, SymbolUpload, ClanWar, ClanBattle, FriendAdd, FriendRemove, BlockAdd, BlockRemove, MailSend, MailTake, MailDelete, MailRead, RoomCreate, RoomEnter, RoomLeave, RoomPassword, RoomKick, RoomSay, NameChange, Ranking, AllianceNotice });

enum_from!(f::SessionRole => p::Role { Login, World });
enum_from!(f::ClientPlatform => p::Platform { Windows, Linux, Macos, Other });
enum_from!(p::HelloRejectReason => f::HelloRejectReason { Version, Realm, Maintenance, Full });
enum_from!(p::LoginFailReason => f::LoginFailReason { BadCredentials, Banned, AlreadyOnline, RateLimited, Maintenance });
enum_from!(p::CreateAccountReason => f::RegistrationResult { Ok, NameTaken, NameInvalid, PasswordWeak, Disabled, RateLimited });
enum_from!(p::WorldPopulation => f::Population { Low, Medium, High, Full });
enum_from!(p::WorldStatus => f::WorldStatus { Open, Locked, Maintenance });
enum_from!(p::CreateCharacterReason => f::CreateResult { Ok, NameTaken, NameInvalid, SlotUsed, NotAllowed });
enum_from!(p::DeleteCharacterReason => f::DeleteResult { Ok, NameMismatch, NotFound, LevelTooHigh, NotAllowed });
enum_from!(p::DisconnectReason => f::DisconnectReason { Shutdown, Kicked, Banned, DuplicateLogin, ProtocolError, Timeout, Version, Maintenance, Other });
enum_from!(f::DisconnectReason => p::DisconnectReason { Shutdown, Kicked, Banned, DuplicateLogin, ProtocolError, Timeout, Version, Maintenance, Other });
enum_from!(p::SystemMessageStyle => f::SystemMessageStyle { Chat, Box, Banner });
enum_from!(p::MoveMode => w::MoveMode { Stop, Walk, Run, Back });
enum_from!(w::MoveMode => p::MoveMode { Stop, Walk, Run, Back });
enum_from!(p::EntityKind => w::EntityKind { Player, Npc, Monster, Item });
enum_from!(p::EntityDespawnReason => w::DespawnReason { OutOfRange, Left, Died, Zone });
enum_from!(p::CompanionRole => w::CompanionRole { Familiar, Guard });
enum_from!(p::ChatChannel => w::ChatChannel { Say, Shout, Whisper, Nation, Gm, Party, Clan, Alliance, Command, Stall });
enum_from!(w::ChatChannel => p::ChatChannel { Say, Shout, Whisper, Nation, Gm, Party, Clan, Alliance, Command, Stall });
enum_from!(p::ChatFailReason => w::ChatFailReason { NoSuchPlayer, Muted, RateLimited, TooLong, Blocked, NoChannel });
enum_from!(p::AttackOutcome => w::AttackOutcome { Hit, Miss, Critical, Block });
enum_from!(p::AttackKind => w::AttackKind { Strike, Ranged, Special });

enum_from!(p::ItemCode => w::ItemCode { Ok, Stale, Busy, NotAllowed, Requirements, TooHeavy, NoSpace, StackLimit, NotEnoughMoney, MoneyLimit, TooFar, Dead, Trading, Cooldown, WrongState, NoTarget, PriceChanged, Declined, Failed, Unavailable, Other });
enum_from!(p::InventoryReason => w::InventoryReason { Move, PickUp, Buy, Sell, Use, Wear, Repair, Service, Trade, Storage, Script, Gm, Expire, Destroy, Drop, Other, Mail, Clan, War, Quest, Skill, Fee, Companion, Stall, Mall, Seal });
enum_from!(p::MoneyPlace => w::MoneyPlace { Carried, Storage, Trade });
enum_from!(w::MoneyPlace => p::MoneyPlace { Carried, Storage, Trade });
enum_from!(p::LootCloseReason => w::LootCloseReason { Empty, Gone, TooFar, NotAllowed });
enum_from!(p::NpcWindow => w::NpcWindow { Menu, Shop, Repair, Storage, Service, Quests, StatReset, Warp, War, SaleBoard });
enum_from!(p::TradePhase => w::TradePhase { None, Waiting, Asked, Open });
enum_from!(p::TradeReason => w::TradeReason { Declined, Cancelled, Busy, Blocked, TooFar, NotAllowed, Failed, Done, Left });
enum_from!(p::TradeSide => w::TradeSide { Own, Partner });
enum_from!(p::ServiceAction => w::ServiceAction { Perform, Preview });
enum_from!(w::ServiceAction => p::ServiceAction { Perform, Preview });

enum_from!(p::SkillCode => w::SkillCode { Unknown, NotKnown, Dead, Stunned, Silenced, State, Busy, Cooldown, Zone, Form, Weapon, NoMp, NoHp, NoItem, NoTarget, BadTarget, TooFar, Already, NotAllowed, Other });
enum_from!(p::SkillHitResult => w::SkillHitResult { Hit, Miss, Critical, Immune, Refused, Resisted });
enum_from!(p::SkillInterruptedReason => w::SkillInterruptedReason { Moved, Hit, Stunned, Silenced, TargetLost, Cancelled, Died, Zone, Failed });
enum_from!(p::CooldownKey => w::CooldownKey { Skill, Group });
enum_from!(p::SkillPointsReason => w::SkillPointsReason { Enter, Spend, Refused, Reset, Level, Class, Gm });
enum_from!(p::SkillResetCode => w::SkillResetCode { Ok, Money, Nothing, NotAllowed, PriceChanged });
enum_from!(p::ClassChangeOfferCode => w::ClassChangeOfferCode { Offer, TooLow, None, NotAllowed });
enum_from!(p::ClassChangeResultCode => w::ClassChangeResultCode { Ok, Money, TooLow, NotAllowed, Refused });

enum_from!(p::DialogStyle => npc::DialogStyle { Talk, Menu, Popup, Viewer, ViewerPick, Story });
enum_from!(p::PromptKind => npc::PromptKind { Number, Text });
enum_from!(p::DialogCloseReason => npc::DialogCloseReason { Closed, TooFar, Dead, Timeout });
enum_from!(npc::DialogCloseReason => p::DialogCloseReason { Closed, TooFar, Dead, Timeout });
enum_from!(p::QuestStatus => npc::QuestStatus { Available, Active, Done, Ready });
enum_from!(p::StatResetCode => npc::StatResetCode { Ok, NotEnoughMoney, NothingToReset, Equipped, Level, Class, PriceChanged, TooFar, Other });
enum_from!(p::WarpSource => npc::WarpSource { Object, Npc });
enum_from!(p::WarpCode => npc::WarpCode { Ok, Level, LevelRange, Money, Nation, War, Siege, Points, NotAllowed, Closed, Busy, Cooldown, TooFar, Full, Other });
enum_from!(p::ObjectService => npc::ObjectService { Bind, Warp, Event, Service, None, Switch });
enum_from!(p::ObjectCode => npc::ObjectCode { Ok, Failed, NotAllowed, TooFar, Nation, Busy });
enum_from!(p::QuestUpdateReason => npc::QuestUpdateReason { Start, Step, Ready, Unready, Complete, Abandon, Set, Gm });
enum_from!(npc::QuestAction => p::QuestAction { Start, Check, Complete, Abandon });
enum_from!(p::QuestCode => npc::QuestCode { Ok, NotAllowed, WrongState, Requirements, Level, Class, Nation, TooFar, TooMany, Cooldown, Choose, TooHeavy, NoSpace, MoneyLimit, Failed, Other });
enum_from!(p::QuestRewardKind => npc::QuestRewardKind { Item, Money, Experience, StatPoints, SkillPoints, NationalPoints });
enum_from!(p::PartyCode => npc::PartyCode { Ok, Declined, Blocked, Timeout, Self_, NotFound, Busy, Pending, Full, Level, Nation, Zone, Region, NotLeader, NotMember, NotAllowed, Other, Clan, ClanZone });
enum_from!(p::PartyRemovedReason => npc::PartyRemovedReason { Left, Kicked, Zone, Offline });
enum_from!(p::PartyDisbandedReason => npc::PartyDisbandedReason { Leader, TooFew, LeaderLeft, Gm, EventOver });
enum_from!(p::PartyLootMode => npc::PartyLootMode { Taker, RoundRobin, Random });
enum_from!(npc::PartyLootMode => p::PartyLootMode { Taker, RoundRobin, Random });
enum_from!(npc::BoardQueryKind => p::BoardQueryKind { All, Seekers, Parties });
enum_from!(p::BoardKind => npc::BoardKind { Seeker, Party });
enum_from!(npc::BoardKind => p::BoardKind { Seeker, Party });
enum_from!(p::BoardAction => npc::BoardAction { Register, Update, Remove, Removed });
enum_from!(p::TownCode => helper::TownCode { Ok, Dead, NotAllowed, Busy, Cooldown, Stunned, Zone, Hp, NoPoint, Other });

enum_from!(p::WarPhase => war::WarPhase { Closed, Open, Closing });
enum_from!(p::StripOp => scenes::StripOp { Set, Remove, Clear });
enum_from!(p::DuelPhase => war::DuelPhase { None, Challenged, Waiting, Fighting });
enum_from!(p::DuelResult => war::DuelResult { Won, Lost, Draw });
enum_from!(p::ArenaKind => war::ArenaKind { Clan, Single });
enum_from!(war::ArenaKind => p::ArenaKind { Clan, Single });
enum_from!(p::ArenaState => war::ArenaState { Waiting, Playing });
enum_from!(p::ArenaOp => war::ArenaOp { Create, Join, Spectate, Leave, List });
enum_from!(p::LobbyActionKind => war::LobbyAction { Enter, Leave, Ready, NotReady, GroupReady, StadiumUp, StadiumDown, RuleUp, RuleDown, StakeUp, StakeDown, Start });
enum_from!(war::LobbyAction => p::LobbyActionKind { Enter, Leave, Ready, NotReady, GroupReady, StadiumUp, StadiumDown, RuleUp, RuleDown, StakeUp, StakeDown, Start });
enum_from!(war::LobbyBetOp => p::LobbyBetOp { Place, Remove });
enum_from!(war::ReportVote => p::ReportVoteKind { Consent, Object, Cancel });
enum_from!(p::QuestionOp => war::QuestionOp { Ask, Asked, Answer, Answered, Detain, Status });
enum_from!(war::QuestionOp => p::QuestionOp { Ask, Asked, Answer, Answered, Detain, Status });
enum_from!(p::RulerWindow => war::RulerWindow { Election, Treasury });
enum_from!(p::ElectionOp => war::ElectionOp { Schedule, Nominate, TurnDown, Nominees, Vote, Plans, Plan, PostPlan });
enum_from!(war::ElectionOp => p::ElectionOp { Schedule, Nominate, TurnDown, Nominees, Vote, Plans, Plan, PostPlan });
enum_from!(p::ElectionPhase => war::ElectionPhase { None, Nomination, Election, ImpeachmentElection });
enum_from!(war::ImpeachRequestOp => p::ImpeachRequestOp { Propose, SenateVote, PublicVote, Status, Supporters });
enum_from!(p::ImpeachReplyOp => war::ImpeachReplyOp { Propose, SenateVote, PublicVote, Status, Supporters, Prompt });
enum_from!(p::ImpeachPhase => war::ImpeachPhase { None, Senate, Public });
enum_from!(p::RulerCommandKind => war::RulerCommand { CoinEvent, ExpEvent, Prize, Weather, RoyalOrder });
enum_from!(war::RulerCommand => p::RulerCommandKind { CoinEvent, ExpEvent, Prize, Weather, RoyalOrder });
enum_from!(p::TreasuryOp => war::TreasuryOp { Check, Collect, Rate, SetRate, RulerItem, Introduction, WriteIntroduction });
enum_from!(war::TreasuryOp => p::TreasuryOp { Check, Collect, Rate, SetRate, RulerItem, Introduction, WriteIntroduction });
enum_from!(war::MapVoteRequestOp => p::MapVoteRequestOp { Time, Maps, Vote });
enum_from!(p::MapVoteReplyOp => war::MapVoteReplyOp { Open, Time, Maps, Vote });
enum_from!(p::SiegeWindow => war::SiegeWindow { Guard, Administration });
enum_from!(p::SiegeOp => war::SiegeOp { Apply, Cancel, Schedule, Assault, Challengers, Defenders, Collect, Tariff, SetRate, SetFee });
enum_from!(war::SiegeOp => p::SiegeOp { Apply, Cancel, Schedule, Assault, Challengers, Defenders, Collect, Tariff, SetRate, SetFee });
enum_from!(p::SiegeScheduleKind => war::SiegeScheduleKind { RegisterFrom, RegisterUntil, Siege });
enum_from!(p::RoomEventPhase => war::RoomEventPhase { None, SignUp, Playing, Decided });
enum_from!(p::WkcCode => scenes::WkcCode { Ok, NotAllowed, NotOpen, WrongZone, NotFound, Offline, Dead, OtherNation, NotLeader, NotMember, Busy, Already, Full, Level, NotEnoughMoney, NotEnoughTreasury, MoneyLimit, TooLong, Invalid, NoSpace, Limit, Declined, Cancelled, NotNominee, NotRuler, NotSenator, TooSoon, NoRuler, InProgress, NotInProgress, Password, NotReady, InParty, Nothing, Unavailable, NotEnoughPoints, Failed, TooFew });

enum_from!(p::Stance => m13::Stance { Assist, Protect, Loot, Hide, Guard, Hold, Watch, Formation, Rest });
enum_from!(p::CompanionCode => m13::CompanionCode { Ok, None, Limit, TooFar, NotAllowed, Stance, NoSupply, Dead, Busy, Hungry, NoTarget, Other });
enum_from!(p::CompanionGoneReason => m13::CompanionGoneReason { Dismissed, Died, Expired, Unequipped, OwnerDied, Zone, Replaced, Logout, Gm, Other });
enum_from!(p::CompanionCommandKind => m13::CompanionCommand { Stance, Attack, Stop, Dismiss, CancelStatus });
enum_from!(m13::CompanionCommand => p::CompanionCommandKind { Stance, Attack, Stop, Dismiss, CancelStatus });
enum_from!(p::CompanionStanceReason => m13::CompanionStanceReason { Rule, Supply, Owner });
enum_from!(p::StallState => m13::StallState { None, SettingUp, Open });
enum_from!(p::FormChoiceCloseReason => m13::FormChoiceCloseReason { Closed, Dead, Timeout, Replaced });
enum_from!(p::FortuneCloseReason => m13::FortuneCloseReason { Closed, TooFar, Dead, Timeout, Replaced });
enum_from!(p::SealMode => m13::SealMode { Seal, Unseal });
enum_from!(m13::SealMode => p::SealMode { Seal, Unseal });
enum_from!(p::SaleKind => m13::SaleKind { Buy, Sell });
enum_from!(m13::SaleKind => p::SaleKind { Buy, Sell });

impl TryFrom<m13::Stance> for p::Stance {
    type Error = ();

    fn try_from(value: m13::Stance) -> Result<Self, Self::Error> {
        Ok(match value {
            m13::Stance::Assist => Self::Assist,
            m13::Stance::Protect => Self::Protect,
            m13::Stance::Loot => Self::Loot,
            m13::Stance::Hide => Self::Hide,
            m13::Stance::Guard => Self::Guard,
            m13::Stance::Hold => Self::Hold,
            m13::Stance::Watch => Self::Watch,
            m13::Stance::Formation => Self::Formation,
            m13::Stance::Rest => Self::Rest,
            m13::Stance::Unknown(_) => return Err(()),
        })
    }
}

impl TryFrom<w::NpcWindow> for p::NpcWindow {
    type Error = ();

    fn try_from(value: w::NpcWindow) -> Result<Self, Self::Error> {
        Ok(match value {
            w::NpcWindow::Menu => Self::Menu,
            w::NpcWindow::Shop => Self::Shop,
            w::NpcWindow::Repair => Self::Repair,
            w::NpcWindow::Storage => Self::Storage,
            w::NpcWindow::Service => Self::Service,
            w::NpcWindow::Quests => Self::Quests,
            w::NpcWindow::StatReset => Self::StatReset,
            w::NpcWindow::Warp => Self::Warp,
            w::NpcWindow::War => Self::War,
            w::NpcWindow::SaleBoard => Self::SaleBoard,
            w::NpcWindow::Unknown(_) => return Err(()),
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct DroppedMessages(HashMap<&'static str, usize>);

impl DroppedMessages {
    fn drop_request(&mut self, name: &'static str) -> Option<p::ClientMessage> {
        let count = self.0.entry(name).or_default();
        *count = count.saturating_add(1);
        if *count == 1 {
            tracing::debug!(
                message = name,
                "client request is not supported by the network session"
            );
        }
        None
    }
}

pub(super) fn front_request(
    message: f::ClientMessage,
    dropped: &mut DroppedMessages,
) -> Option<p::ClientMessage> {
    use f::ClientMessage as C;
    Some(match message {
        C::Hello {
            protocol: [major, minor],
            client_build,
            platform,
            realm,
            role,
        } => p::ClientMessage::Hello(p::Hello {
            protocol: p::ProtocolVersion { major, minor },
            client_build,
            platform: platform.into(),
            realm,
            role: role.into(),
            extensions: Vec::new(),
        }),
        C::Login { account, password } => p::ClientMessage::Login(p::Login {
            account: account.0,
            password: password.0,
        }),
        C::CreateAccount { account, password } => p::ClientMessage::CreateAccount(p::CreateAccount {
            account: account.0,
            password: password.0,
        }),
        C::ServerListRequest => p::ClientMessage::ServerListRequest(p::ServerListRequest {}),
        C::SelectServer { world } => p::ClientMessage::SelectServer(p::SelectServer { world }),
        C::Ticket { ticket } => p::ClientMessage::Ticket(p::Ticket {
            ticket: ticket.0.to_vec(),
        }),
        C::CreateCharacter {
            slot,
            name,
            nation,
            race,
            class,
            appearance,
            stats,
        } => p::ClientMessage::CreateCharacter(p::CreateCharacter {
            slot,
            name,
            nation,
            race,
            class,
            appearance,
            stats: stats
                .into_iter()
                .map(|stat| p::CreationStat {
                    id: stat.id,
                    points: stat.points,
                })
                .collect(),
        }),
        C::DeleteCharacter { id, confirm_name } => {
            p::ClientMessage::DeleteCharacter(p::DeleteCharacter { id, confirm_name })
        }
        C::SelectCharacter { id } => p::ClientMessage::SelectCharacter(p::SelectCharacter { id }),
        C::ZoneReady { zone } => p::ClientMessage::ZoneReady(p::ZoneReady { zone }),
        C::Disconnect { reason, detail } => p::ClientMessage::Disconnect(p::Disconnect {
            reason: reason.into(),
            detail: detail.map(|id| id.0),
        }),
        C::ReturnToCharacterSelect => {
            p::ClientMessage::ReturnToCharacterSelect(p::ReturnToCharacterSelect {})
        }
        C::Logout => p::ClientMessage::Logout(p::Logout {}),
        C::RenameCharacter { .. } => return dropped.drop_request("RenameCharacter"),
    })
}

pub(super) fn world_request(
    message: w::ClientMessage,
    dropped: &mut DroppedMessages,
) -> Option<p::ClientMessage> {
    use w::ClientMessage as C;
    Some(match message {
        C::MoveInput {
            seq,
            tick,
            position,
            heading,
            mode,
            speed,
        } => p::ClientMessage::MoveInput(p::MoveInput {
            seq,
            tick,
            position,
            heading,
            mode: mode.into(),
            speed,
        }),
        C::Interact { target } => p::ClientMessage::Interact(p::Interact { target }),
        C::Emote { action } => p::ClientMessage::Emote(p::Emote { action }),
        C::Posture { sitting } => p::ClientMessage::Posture(p::Posture { sitting }),
        C::ChatSend { channel, to, text } => p::ClientMessage::ChatSend(p::ChatSend {
            channel: channel.into(),
            to,
            text,
        }),
        C::WhisperBlock { blocked } => p::ClientMessage::WhisperBlock(p::WhisperBlock { blocked }),
        C::GmCommand { line } => p::ClientMessage::GmCommand(p::GmCommand { line }),
        // Combat (0x0500): the server handles these since M6 (WLD-030 to WLD-035, WLD-097).
        C::Target { target } => p::ClientMessage::Target(p::Target { target }),
        C::AttackStart { target } => p::ClientMessage::AttackStart(p::AttackStart { target }),
        C::AttackStop => p::ClientMessage::AttackStop(p::AttackStop {}),
        C::RespawnRequest => p::ClientMessage::RespawnRequest(p::RespawnRequest {}),
        C::TargetHpRequest { target } => p::ClientMessage::TargetHpRequest(p::TargetHpRequest { target }),
        // ObjectUse (NQS-104) comes with a later wire range.
        C::ObjectUse { event_id } => p::ClientMessage::ObjectUse(p::ObjectUse { event_id }),
        C::SkillCast {
            seq,
            skill,
            target,
            point,
            power,
            status,
            familiar,
        } => p::ClientMessage::SkillCast(p::SkillCast {
            seq,
            skill,
            target,
            point,
            power,
            status,
            familiar,
        }),
        C::SkillCancel => p::ClientMessage::SkillCancel(p::SkillCancel {}),
        C::ProjectileHit {
            cast,
            target,
            point,
            projectile,
        } => p::ClientMessage::ProjectileHit(p::ProjectileHit {
            cast,
            target,
            point,
            projectile,
        }),
        C::StatusCancel { instance } => p::ClientMessage::StatusCancel(p::StatusCancel { instance }),
        C::SkillPointSpend { page, points } => {
            p::ClientMessage::SkillPointSpend(p::SkillPointSpend { page, points })
        }
        C::SkillReset { npc, query, price } => {
            p::ClientMessage::SkillReset(p::SkillReset { npc, query, price })
        }
        C::ClassChangeQuery { npc } => p::ClientMessage::ClassChangeQuery(p::ClassChangeQuery { npc }),
        C::ClassChange { npc, class } => p::ClientMessage::ClassChange(p::ClassChange { npc, class }),
        C::ItemMove {
            seq,
            from,
            to,
            serial,
            count,
        } => p::ClientMessage::ItemMove(p::ItemMove {
            seq,
            from: from.into(),
            to: to.into(),
            serial,
            count,
        }),
        C::ItemDestroy {
            seq,
            at,
            serial,
            count,
        } => p::ClientMessage::ItemDestroy(p::ItemDestroy {
            seq,
            at: at.into(),
            serial,
            count,
        }),
        C::ItemUse {
            seq,
            at,
            serial,
            target,
            point,
            status,
        } => p::ClientMessage::ItemUse(p::ItemUse {
            seq,
            at: at.into(),
            serial,
            target,
            point,
            status,
        }),
        C::ItemDrop {
            seq,
            at,
            serial,
            count,
        } => p::ClientMessage::ItemDrop(p::ItemDrop {
            seq,
            at: at.into(),
            serial,
            count,
        }),
        C::MoneyMove {
            seq,
            from,
            to,
            amount,
        } => p::ClientMessage::MoneyMove(p::MoneyMove {
            seq,
            from: from.into(),
            to: to.into(),
            amount,
        }),
        C::InventoryRequest => p::ClientMessage::InventoryRequest(p::InventoryRequest {}),
        C::LootOpen { bundle } => p::ClientMessage::LootOpen(p::LootOpen { bundle }),
        C::LootTake { seq, bundle, index } => p::ClientMessage::LootTake(p::LootTake { seq, bundle, index }),
        C::NpcMenuChoice { npc, menu, choice } => {
            p::ClientMessage::NpcMenuChoice(p::NpcMenuChoice { npc, menu, choice })
        }
        C::ShopBuy {
            seq,
            npc,
            shop,
            item,
            count,
            to,
            price,
            page,
            place,
        } => p::ClientMessage::ShopBuy(p::ShopBuy {
            seq,
            npc,
            shop,
            item,
            count,
            to: to.map(Into::into),
            price,
            page,
            place,
        }),
        C::ShopSell {
            seq,
            npc,
            at,
            serial,
            count,
            price,
        } => p::ClientMessage::ShopSell(p::ShopSell {
            seq,
            npc,
            at: at.into(),
            serial,
            count,
            price,
        }),
        C::Repair {
            seq,
            npc,
            at,
            serial,
            price,
        } => p::ClientMessage::Repair(p::Repair {
            seq,
            npc,
            at: at.into(),
            serial,
            price,
        }),
        C::NpcWindowClose {
            npc,
            window,
            code,
            detail,
        } => {
            let (Ok(window), None, None) = (window.try_into(), code, detail) else {
                return dropped.drop_request("NpcWindowClose");
            };
            p::ClientMessage::NpcWindowClose(p::NpcWindowClose {
                npc,
                window,
                code: None,
                detail: None,
            })
        }
        C::TradeAsk { target } => p::ClientMessage::TradeAsk(p::TradeAsk { target }),
        C::TradeAnswer { accept } => p::ClientMessage::TradeAnswer(p::TradeAnswer { accept }),
        C::TradeOffer {
            seq,
            at,
            serial,
            count,
        } => p::ClientMessage::TradeOffer(p::TradeOffer {
            seq,
            at: at.into(),
            serial,
            count,
        }),
        C::TradeDecide => p::ClientMessage::TradeDecide(p::TradeDecide {}),
        C::TradeCancel => p::ClientMessage::TradeCancel(p::TradeCancel {}),
        C::ServiceRequest {
            seq,
            npc,
            service,
            action,
            inputs,
            text,
        } => p::ClientMessage::ServiceRequest(p::ServiceRequest {
            seq,
            npc,
            service,
            action: action.into(),
            inputs: inputs.into_iter().map(Into::into).collect(),
            text,
        }),
        C::SpendStatPoint { seq, stat, points } => {
            p::ClientMessage::SpendStatPoint(p::SpendStatPoint { seq, stat, points })
        }
        C::SealInfoRequest { seq, serial } => {
            p::ClientMessage::SealInfoRequest(p::SealInfoRequest { seq, serial })
        }
        C::MallRequest { seq } => p::ClientMessage::MallRequest(p::MallRequest { seq }),
        C::StatReset { npc, query, price } => p::ClientMessage::StatReset(p::StatReset { npc, query, price }),
    })
}

pub(super) fn m10_request(message: m10::ClientMessage) -> p::ClientMessage {
    use m10::ClientMessage as C;
    match message {
        C::NpcAnswer { token, choice, pick } => {
            p::ClientMessage::NpcAnswer(p::NpcAnswer { token, choice, pick })
        }
        C::NpcPromptAnswer { token, number, text } => {
            p::ClientMessage::NpcPromptAnswer(p::NpcPromptAnswer { token, number, text })
        }
        C::NpcDialogClose { token, reason } => p::ClientMessage::NpcDialogClose(p::NpcDialogClose {
            token,
            reason: reason.into(),
        }),
        C::NpcQuestChoose { npc, quest } => {
            p::ClientMessage::NpcQuestChoose(p::NpcQuestChoose { npc, quest })
        }
        C::WarpChoose { token, id } => p::ClientMessage::WarpChoose(p::WarpChoose { token, id }),
        C::QuestRequest {
            seq,
            action,
            quest,
            npc,
            pick,
        } => p::ClientMessage::QuestRequest(p::QuestRequest {
            seq,
            action: action.into(),
            quest,
            npc,
            pick,
        }),
        C::PartyInvite { name } => p::ClientMessage::PartyInvite(p::PartyInvite { name }),
        C::PartyAnswer {
            from,
            accept,
            blocked,
        } => p::ClientMessage::PartyAnswer(p::PartyAnswer {
            from,
            accept,
            blocked,
        }),
        C::PartyLeave {} => p::ClientMessage::PartyLeave(p::PartyLeave {}),
        C::PartyKick { member } => p::ClientMessage::PartyKick(p::PartyKick { member }),
        C::PartyDisband {} => p::ClientMessage::PartyDisband(p::PartyDisband {}),
        C::PartyPromote { member } => p::ClientMessage::PartyPromote(p::PartyPromote { member }),
        C::PartyLoot { mode } => p::ClientMessage::PartyLoot(p::PartyLoot { mode: mode.into() }),
        C::BoardQuery {
            page,
            kind,
            zone,
            level_band,
        } => p::ClientMessage::BoardQuery(p::BoardQuery {
            page,
            kind: kind.into(),
            zone,
            level_band,
        }),
        C::BoardRegister {
            kind,
            wanted,
            message,
        } => p::ClientMessage::BoardRegister(p::BoardRegister {
            kind: kind.into(),
            wanted,
            message,
        }),
        C::BoardRemove {} => p::ClientMessage::BoardRemove(p::BoardRemove {}),
        C::BoardJoinAsk { leader } => p::ClientMessage::BoardJoinAsk(p::BoardJoinAsk { leader }),
        C::BoardJoinAnswer { seeker, accept } => {
            p::ClientMessage::BoardJoinAnswer(p::BoardJoinAnswer { seeker, accept })
        }
        C::TownReturn { seq } => p::ClientMessage::TownReturn(p::TownReturn { seq }),
        C::Recommend { target } => p::ClientMessage::Recommend(p::Recommend { target }),
        C::WarInfoRequest { war } => p::ClientMessage::WarInfoRequest(p::WarInfoRequest { war }),
        C::EventJoin { war, join } => p::ClientMessage::EventJoin(p::EventJoin { war, join }),
    }
}

pub(super) fn war_request(message: war::ClientMessage) -> p::ClientMessage {
    use war::ClientMessage as C;
    match message {
        C::DuelChallenge { target } => p::ClientMessage::DuelChallenge(p::DuelChallenge { target }),
        C::DuelAnswer { accept } => p::ClientMessage::DuelAnswer(p::DuelAnswer { accept }),
        C::ArenaListRequest { npc, page } => {
            p::ClientMessage::ArenaListRequest(p::ArenaListRequest { npc, page })
        }
        C::ArenaCreate {
            npc,
            kind,
            name,
            password,
        } => p::ClientMessage::ArenaCreate(p::ArenaCreate {
            npc,
            kind: kind.into(),
            name,
            password,
        }),
        C::ArenaJoin {
            npc,
            room,
            spectate,
            password,
        } => p::ClientMessage::ArenaJoin(p::ArenaJoin {
            npc,
            room,
            spectate,
            password,
        }),
        C::LobbyAction { action } => p::ClientMessage::LobbyAction(p::LobbyAction {
            action: action.into(),
        }),
        C::LobbyChat { text, .. } => p::ClientMessage::LobbyChat(p::LobbyChat { from: None, text }),
        C::LobbyBet {
            slot,
            op,
            at,
            serial,
            count,
        } => p::ClientMessage::LobbyBet(p::LobbyBet {
            slot,
            op: op.into(),
            at: at.map(Into::into),
            serial,
            count,
        }),
        C::Report { name, charge } => p::ClientMessage::Report(p::Report { name, charge }),
        C::ReportListRequest { page } => p::ClientMessage::ReportListRequest(p::ReportListRequest { page }),
        C::ReportVote { report, vote } => p::ClientMessage::ReportVote(p::ReportVote {
            report,
            vote: vote.into(),
        }),
        C::Question {
            op,
            name,
            text,
            count,
            ..
        } => p::ClientMessage::Question(p::Question {
            op: op.into(),
            name,
            text,
            count,
            code: None,
        }),
        C::ElectionRequest { npc, op, name, text } => p::ClientMessage::ElectionRequest(p::ElectionRequest {
            npc,
            op: op.into(),
            name,
            text,
        }),
        C::ImpeachRequest { npc, op, in_favour } => p::ClientMessage::ImpeachRequest(p::ImpeachRequest {
            npc,
            op: op.into(),
            in_favour,
        }),
        C::RulerCommand {
            command,
            rate,
            name,
            amount,
            weather,
            text,
        } => p::ClientMessage::RulerCommand(p::RulerCommand {
            command: command.into(),
            rate,
            name,
            amount,
            weather,
            text,
        }),
        C::TreasuryRequest { npc, op, rate, text } => p::ClientMessage::TreasuryRequest(p::TreasuryRequest {
            npc,
            op: op.into(),
            rate,
            text,
        }),
        C::MapVoteRequest { npc, op, zone } => p::ClientMessage::MapVoteRequest(p::MapVoteRequest {
            npc,
            op: op.into(),
            zone,
        }),
        C::SiegeRequest {
            npc,
            castle,
            op,
            town,
            rate,
            fee,
        } => p::ClientMessage::SiegeRequest(p::SiegeRequest {
            npc,
            castle,
            op: op.into(),
            town,
            rate,
            fee,
        }),
        C::CloakBuy { npc, cloak, colour } => p::ClientMessage::CloakBuy(p::CloakBuy { npc, cloak, colour }),
    }
}

pub(super) fn disconnect(role: f::SessionRole, value: p::Disconnect) -> SessionEvent {
    SessionEvent::Message {
        role,
        message: local_disconnect(value),
    }
}

pub(super) fn m11_request(request: m11::ClientMessage) -> p::ClientMessage {
    use m11::ClientMessage as C;
    use p::ClientMessage as P;

    match request {
        C::ClanCreate { name } => P::ClanCreate(p::ClanCreate { name }),
        C::ClanInvite { target } => P::ClanInvite(p::ClanInvite { target }),
        C::ClanInviteAnswer { invite, accept } => P::ClanInviteAnswer(p::ClanInviteAnswer { invite, accept }),
        C::ClanLeave {} => P::ClanLeave(p::ClanLeave {}),
        C::ClanRemove { name } => P::ClanRemove(p::ClanRemove { name }),
        C::ClanSetDuty { name, duty } => P::ClanSetDuty(p::ClanSetDuty { name, duty }),
        C::ClanDisband {} => P::ClanDisband(p::ClanDisband {}),
        C::ClanNoticeSet { text } => P::ClanNoticeSet(p::ClanNoticeSet { text }),
        C::ClanMembersRequest {} => P::ClanMembersRequest(p::ClanMembersRequest {}),
        C::ClanTransferCandidatesRequest {} => {
            P::ClanTransferCandidatesRequest(p::ClanTransferCandidatesRequest {})
        }
        C::ClanTransfer { name } => P::ClanTransfer(p::ClanTransfer { name }),
        // CSC-025 (Q-2425): 0x0B13, written by the server's protocol change.
        C::ClanMemberNoteSet { text } => P::ClanMemberNoteSet(p::ClanMemberNoteSet { text }),
        C::ClanPointsRequest {} => P::ClanPointsRequest(p::ClanPointsRequest {}),
        C::ClanDonate { amount } => P::ClanDonate(p::ClanDonate { amount }),
        C::ClanMethodSet { method } => P::ClanMethodSet(p::ClanMethodSet {
            method: method.into(),
        }),
        C::ClanDonationsRequest {} => P::ClanDonationsRequest(p::ClanDonationsRequest {}),
        C::AllianceInvite { target } => P::AllianceInvite(p::AllianceInvite { target }),
        C::AllianceAnswer { invite, accept } => P::AllianceAnswer(p::AllianceAnswer { invite, accept }),
        C::AllianceRemove { clan } => P::AllianceRemove(p::AllianceRemove { clan }),
        C::AllianceLeave {} => P::AllianceLeave(p::AllianceLeave {}),
        C::AllianceListRequest {} => P::AllianceListRequest(p::AllianceListRequest {}),
        C::AllianceNoticeSet { text } => P::AllianceNoticeSet(p::AllianceNoticeSet { text }),
        C::SymbolCheck {} => P::SymbolCheck(p::SymbolCheck {}),
        C::SymbolUpload {
            width,
            height,
            pixels,
        } => P::SymbolUpload(p::SymbolUpload {
            width,
            height,
            pixels,
        }),
        C::SymbolRequest { clans } => P::SymbolRequest(p::SymbolRequest { clans }),
        C::ClanWarDeclare { kind, target, name } => P::ClanWarDeclare(p::ClanWarDeclare {
            kind: kind.into(),
            target,
            name,
        }),
        C::ClanWarAnswer { challenge, accept } => P::ClanWarAnswer(p::ClanWarAnswer { challenge, accept }),
        C::ClanWarWithdraw {} => P::ClanWarWithdraw(p::ClanWarWithdraw {}),
        C::ClanWarSurrender {} => P::ClanWarSurrender(p::ClanWarSurrender {}),
        C::FriendListRequest {} => P::FriendListRequest(p::FriendListRequest {}),
        C::FriendAdd { name } => P::FriendAdd(p::FriendAdd { name }),
        C::FriendRemove { name } => P::FriendRemove(p::FriendRemove { name }),
        C::BlockAdd { name } => P::BlockAdd(p::BlockAdd { name }),
        C::BlockRemove { name } => P::BlockRemove(p::BlockRemove { name }),
        C::MailListRequest {} => P::MailListRequest(p::MailListRequest {}),
        C::MailRead { id } => P::MailRead(p::MailRead { id }),
        C::MailTake { id } => P::MailTake(p::MailTake { id }),
        C::MailDelete { ids } => P::MailDelete(p::MailDelete { ids }),
        C::MailSend {
            to,
            subject,
            text,
            money,
            item,
            postage,
        } => P::MailSend(p::MailSend {
            to,
            subject,
            text,
            money,
            item: item.map(Into::into),
            postage,
        }),
        C::RoomCreate {
            name,
            limit,
            password,
        } => P::RoomCreate(p::RoomCreate {
            name,
            limit,
            password,
        }),
        C::RoomEnter { owner, password } => P::RoomEnter(p::RoomEnter { owner, password }),
        C::RoomLeave {} => P::RoomLeave(p::RoomLeave {}),
        C::RoomSay { text } => P::RoomSay(p::RoomSay { text }),
        C::RoomSetPassword { password } => P::RoomSetPassword(p::RoomSetPassword { password }),
        C::RoomKick { name } => P::RoomKick(p::RoomKick { name }),
        C::NameChange { ticket, name } => P::NameChange(p::NameChange { ticket, name }),
        C::RankingRequest {
            ranking,
            nation,
            page,
        } => P::RankingRequest(p::RankingRequest {
            ranking,
            nation,
            page,
        }),
    }
}

pub(super) fn m13_request(
    message: m13::ClientMessage,
    dropped: &mut DroppedMessages,
) -> Option<p::ClientMessage> {
    use m13::ClientMessage as C;
    use p::ClientMessage as P;
    Some(match message {
        C::CompanionCommand {
            seq,
            companion,
            command,
            stance,
            target,
            status,
        } => {
            let Ok(stance) = stance.map(p::Stance::try_from).transpose() else {
                return dropped.drop_request("CompanionCommand");
            };
            P::CompanionCommand(p::CompanionCommand {
                seq,
                companion,
                command: command.into(),
                stance,
                target,
                status,
            })
        }
        C::FamiliarFeed { seq, at, serial } => P::FamiliarFeed(p::FamiliarFeed {
            seq,
            at: at.into(),
            serial,
        }),
        C::FamiliarSpeak { message } => P::FamiliarSpeak(p::FamiliarSpeak { message }),
        C::FamiliarLootFilter {
            stackable,
            min_value,
            enabled,
        } => P::FamiliarLootFilter(p::FamiliarLootFilter {
            stackable,
            min_value,
            enabled,
        }),
        C::StallOpen { seq } => P::StallOpen(p::StallOpen { seq }),
        C::StallAdd {
            seq,
            place,
            at,
            serial,
            count,
            price,
        } => P::StallAdd(p::StallAdd {
            seq,
            place,
            at: at.into(),
            serial,
            count,
            price,
        }),
        C::StallRemove { seq, place } => P::StallRemove(p::StallRemove { seq, place }),
        C::StallStart { seq, title } => P::StallStart(p::StallStart { seq, title }),
        C::StallClose => P::StallClose(p::StallClose {}),
        C::StallBrowse { seq, owner } => P::StallBrowse(p::StallBrowse { seq, owner }),
        C::StallBuy {
            seq,
            owner,
            place,
            serial,
            count,
            price,
            to,
        } => P::StallBuy(p::StallBuy {
            seq,
            owner,
            place,
            serial,
            count,
            price,
            to: to.map(Into::into),
        }),
        C::StallLeave => P::StallLeave(p::StallLeave {}),
        C::MallBuy { seq, offer, price } => P::MallBuy(p::MallBuy { seq, offer, price }),
        C::MallClose => P::MallClose(p::MallClose {}),
        C::FormChoose { seq, token, row } => P::FormChoose(p::FormChoose { seq, token, row }),
        C::FormChoiceClose {
            token,
            reason: m13::FormChoiceCloseReason::Closed,
        } => P::FormChoiceClose(p::FormChoiceClose {
            token,
            reason: p::FormChoiceCloseReason::Closed,
        }),
        C::FormChoiceClose { .. } => return dropped.drop_request("FormChoiceClose"),
        C::FortuneDraw { seq, token, pick } => P::FortuneDraw(p::FortuneDraw { seq, token, pick }),
        C::FortuneAccept { seq, token } => P::FortuneAccept(p::FortuneAccept { seq, token }),
        C::FortuneClose {
            token,
            reason: m13::FortuneCloseReason::Closed,
        } => P::FortuneClose(p::FortuneClose {
            token,
            reason: p::FortuneCloseReason::Closed,
        }),
        C::FortuneClose { .. } => return dropped.drop_request("FortuneClose"),
        C::SealList {
            seq,
            mode,
            at,
            serial,
        } => P::SealList(p::SealList {
            seq,
            mode: mode.into(),
            at: at.into(),
            serial,
        }),
        C::SealCharacter {
            seq,
            at,
            serial,
            character,
            name,
            code,
        } => P::SealCharacter(p::SealCharacter {
            seq,
            at: at.into(),
            serial,
            character,
            name,
            code,
        }),
        C::UnsealCharacter {
            seq,
            at,
            serial,
            slot,
        } => P::UnsealCharacter(p::UnsealCharacter {
            seq,
            at: at.into(),
            serial,
            slot,
        }),
        C::SaleBoardQuery {
            seq,
            kind,
            page,
            open,
        } => P::SaleBoardQuery(p::SaleBoardQuery {
            seq,
            kind: kind.into(),
            page,
            open,
        }),
        C::SaleBoardRegister {
            seq,
            kind,
            title,
            memo,
            price,
        } => P::SaleBoardRegister(p::SaleBoardRegister {
            seq,
            kind: kind.into(),
            title,
            memo,
            price,
        }),
        C::SaleBoardRemove { seq, kind, post } => P::SaleBoardRemove(p::SaleBoardRemove {
            seq,
            kind: kind.into(),
            post,
        }),
        C::SaleBoardTrade { seq, kind, post, fee } => P::SaleBoardTrade(p::SaleBoardTrade {
            seq,
            kind: kind.into(),
            post,
            fee,
        }),
    })
}

fn local_disconnect(value: p::Disconnect) -> f::ServerMessage {
    f::ServerMessage::Disconnect {
        reason: value.reason.into(),
        detail: value.detail.map(StringId),
    }
}

pub(super) fn received(
    role: f::SessionRole,
    message: p::ServerMessage,
) -> Result<Option<SessionEvent>, &'static str> {
    use f::ServerMessage as F;
    use w::ServerMessage as W;

    let front = |message| SessionEvent::Message { role, message };
    let world = SessionEvent::WorldMessage;
    let event = match message {
        p::ServerMessage::HelloOk(p::HelloOk {
            protocol,
            realm_name,
            content_release,
            release_hash,
            motd,
            extensions: _, // The local client does not use operator extensions yet.
            registration,
        }) => front(F::HelloOk {
            protocol: [protocol.major, protocol.minor],
            realm_name,
            content_release,
            release_hash: release_hash.try_into().map_err(|_| "release_hash")?,
            motd: motd.map(StringId),
            registration,
        }),
        p::ServerMessage::HelloReject(value) => front(F::HelloReject {
            reason: value.reason.into(),
            min_client_build: value.min_client_build,
        }),
        p::ServerMessage::LoginOk(value) => front(F::LoginOk {
            account_id: value.account_id,
            gm_level: value.gm_level,
        }),
        p::ServerMessage::LoginFail(value) => front(F::LoginFail {
            reason: value.reason.into(),
            until: value.until,
            retry_after: value.retry_after,
        }),
        p::ServerMessage::CreateAccountResult(value) => front(F::CreateAccountResult {
            result: value.result.into(),
        }),
        p::ServerMessage::ServerList(value) => front(F::ServerList {
            worlds: value.worlds.into_iter().map(Into::into).collect(),
            rulers: value
                .rulers
                .map(|entries| entries.into_iter().map(Into::into).collect()),
        }),
        p::ServerMessage::WorldTicket(value) => front(F::WorldTicket {
            ticket: f::Ticket(value.ticket.try_into().map_err(|_| "ticket")?),
            host: value.host,
            port: value.port,
            expires_in: value.expires_in,
        }),
        p::ServerMessage::CharacterList(value) => front(F::CharacterList {
            slots: value.slots.into_iter().map(|slot| slot.map(Into::into)).collect(),
            last_winner: value.last_winner,
        }),
        p::ServerMessage::DeleteCharacterResult(value) => front(F::DeleteCharacterResult {
            result: value.result.into(),
        }),
        p::ServerMessage::LogoutCountdown(value) => front(F::LogoutCountdown {
            seconds: value.seconds,
        }),
        p::ServerMessage::Disconnect(value) => front(local_disconnect(value)),
        p::ServerMessage::CreateCharacterResult(value) => front({
            let result = value.result.into();
            if (result == f::CreateResult::Ok) != value.summary.is_some() {
                return Err("CreateCharacterResult.summary");
            }
            F::CreateCharacterResult {
                result,
                summary: value.summary.map(Into::into),
            }
        }),
        p::ServerMessage::SystemMessage(value) if role == f::SessionRole::Login => front(F::SystemMessage {
            text: StringId(value.text),
            args: value.args,
            style: value.style.into(),
        }),
        p::ServerMessage::EnterWorld(value) => world(W::EnterWorld {
            zone: value.zone,
            position: value.position,
            heading: value.heading,
            character: Box::new(value.self_state.into()),
            tick: value.tick,
            tick_rate: value.tick_rate,
            time_of_day: value.time_of_day,
            entity: value.entity,
        }),
        p::ServerMessage::ZoneEntered(value) => world(W::ZoneEntered { zone: value.zone }),
        p::ServerMessage::MoveCorrection(value) => world(W::MoveCorrection {
            seq: value.seq,
            position: value.position,
            heading: value.heading,
        }),
        p::ServerMessage::EntityDespawn(value) => world(W::EntityDespawn {
            id: value.id,
            reason: value.reason.into(),
        }),
        p::ServerMessage::EntityMove(value) => world(W::EntityMove {
            id: value.id,
            tick: value.tick,
            position: value.position,
            heading: value.heading,
            mode: value.mode.into(),
            speed: value.speed,
        }),
        p::ServerMessage::EntityState(value) => world(W::EntityState {
            id: value.id,
            hp_pct: percent(value.hp_pct, "EntityState.hp_pct")?,
            state: value.state,
        }),
        p::ServerMessage::ZoneChange(value) => world(W::ZoneChange {
            zone: value.zone,
            position: value.position,
            heading: value.heading,
        }),
        p::ServerMessage::Teleport(value) => world(W::Teleport {
            position: value.position,
            heading: value.heading,
        }),
        p::ServerMessage::TimeOfDay(value) => world(W::TimeOfDay {
            time: value.time,
            year: value.year,
            month: value.month,
            day: value.day,
            weather: value.weather,
            intensity: percent(value.intensity, "TimeOfDay.intensity")?,
        }),
        p::ServerMessage::SelfStats(value) => world(W::SelfStats {
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
            stats: value.stats.into_iter().map(Into::into).collect(),
            experience: value.experience,
            hp_source: value.hp_source,
            attack_interval: value.attack_interval,
            attack_reach: value.attack_reach,
            attack_centre_limit: value.attack_centre_limit,
        }),
        p::ServerMessage::EntityAction(value) => world(W::EntityAction {
            id: value.id,
            action: value.action,
            target: value.target,
        }),
        p::ServerMessage::EventEffect(value) => world(W::EventEffect {
            id: value.id,
            event: value.event,
        }),
        p::ServerMessage::LevelChange(value) => world(W::LevelChange {
            id: value.id,
            level: value.level,
            own: value.own.map(Into::into),
        }),
        p::ServerMessage::EntityLooks(value) => world(W::EntityLooks {
            id: value.id,
            appearance: value.appearance,
            equipment: value.equipment.into_iter().map(Into::into).collect(),
            form: value.form,
            wear: wear(value.wear)?,
        }),
        p::ServerMessage::ExperienceBonus(value) => world(W::ExperienceBonus {
            id: value.id,
            times: value.times,
        }),
        p::ServerMessage::ChatReceive(value) => world(W::ChatReceive {
            channel: value.channel.into(),
            from_id: value.from_id,
            from: value.from,
            text: value.text,
            sender: value.sender.map(Into::into),
            to: value.to,
        }),
        p::ServerMessage::ChatFail(value) => world(W::ChatFail {
            reason: value.reason.into(),
        }),
        p::ServerMessage::Notice(value) => world(W::Notice {
            kind: value.kind,
            text: value.text.map(StringId),
            args: value.args,
            literal: value.literal,
            from: value.from,
        }),
        p::ServerMessage::AttackResult(value) => world(W::AttackResult {
            attacker: value.attacker,
            target: value.target,
            result: value.result.into(),
            damage: value.damage,
            target_hp_pct: percent(value.target_hp_pct, "AttackResult.target_hp_pct")?,
            kind: value.kind.map(Into::into),
        }),
        p::ServerMessage::Death(value) => world(W::Death {
            id: value.id,
            killer: value.killer,
        }),
        p::ServerMessage::Respawn(value) => world(W::Respawn {
            zone: value.zone,
            position: value.position,
            heading: value.heading,
            hp: value.hp,
            mp: value.mp,
        }),
        p::ServerMessage::TargetHp(value) => world(W::TargetHp {
            id: value.id,
            hp: value.hp,
            hp_max: value.hp_max,
            change: value.change,
        }),
        p::ServerMessage::GmResult(value) => world(W::GmResult {
            ok: value.ok,
            text: value.text,
        }),
        p::ServerMessage::SystemMessage(value) => world(W::SystemMessage {
            text: StringId(value.text),
            args: value.args,
            style: value.style.into(),
        }),
        p::ServerMessage::EntitySpawn(value) => world(spawn(value)?),
        p::ServerMessage::Inventory(value) => world(W::Inventory {
            money: value.money,
            weight: value.weight,
            capacity: value.capacity,
            areas: value.areas.into_iter().map(Into::into).collect(),
            slots: value.slots.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::InventoryUpdate(value) => world(W::InventoryUpdate {
            reason: value.reason.into(),
            changes: value.changes.into_iter().map(Into::into).collect(),
            money: value.money,
            weight: value.weight.map(Into::into),
            areas: value
                .areas
                .map(|areas| areas.into_iter().map(Into::into).collect()),
            notice: value.notice.map(Into::into),
        }),
        p::ServerMessage::ItemResult(value) => world(W::ItemResult {
            seq: value.seq,
            code: value.code.into(),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::LootAvailable(value) => world(W::LootAvailable {
            bundle: value.bundle,
            corpse: value.corpse,
        }),
        p::ServerMessage::LootContents(value) => world(W::LootContents {
            bundle: value.bundle,
            money: value.money,
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::LootClosed(value) => world(W::LootClosed {
            bundle: value.bundle,
            reason: value.reason.into(),
        }),
        p::ServerMessage::LootNotice(value) => world(W::LootNotice {
            taker: value.taker,
            receiver: value.receiver,
            item: value.item,
            count: value.count,
        }),
        p::ServerMessage::FamiliarRecords(value) => world(W::FamiliarRecords {
            full: value.full,
            records: value.records.into_iter().map(Into::into).collect(),
            removed: value.removed,
        }),
        p::ServerMessage::CompanionInfo(value) => world(W::CompanionInfo {
            id: value.id,
            role: value.role.into(),
            kind: value.kind,
            serial: value.serial,
            name: value.name,
            level: value.level,
            stance: value.stance.into(),
            stances: value.stances.into_iter().map(Into::into).collect(),
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
            satiety: value.satiety,
            progress: value.progress,
            attack: value.attack,
            defence: value.defence,
            resists: value.resists,
            expires: value.expires,
            replaced: value.replaced,
        }),
        p::ServerMessage::CompanionGone(value) => world(W::CompanionGone {
            id: value.id,
            serial: value.serial,
            reason: value.reason.into(),
        }),
        p::ServerMessage::CompanionVitals(value) => world(W::CompanionVitals {
            id: value.id,
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
            satiety: value.satiety,
        }),
        p::ServerMessage::FamiliarProgress(value) => world(W::FamiliarProgress {
            id: value.id,
            level: value.level,
            progress: value.progress,
            change: value.change,
            levelled: value.levelled,
            attack: value.attack,
            defence: value.defence,
            resists: value.resists,
        }),
        p::ServerMessage::CompanionCommandResult(value) => world(W::CompanionCommandResult {
            seq: value.seq,
            companion: value.companion,
            command: value.command.into(),
            code: value.code.into(),
            stance: value.stance.map(Into::into),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::CompanionStanceChanged(value) => world(W::CompanionStanceChanged {
            id: value.id,
            stance: value.stance.into(),
            reason: value.reason.into(),
        }),
        p::ServerMessage::CompanionTarget(value) => world(W::CompanionTarget {
            id: value.id,
            target: value.target,
        }),
        p::ServerMessage::FamiliarFeedResult(value) => world(W::FamiliarFeedResult {
            seq: value.seq,
            code: value.code.into(),
            gain: value.gain,
            satiety: value.satiety,
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::CompanionSpeech(value) => world(W::CompanionSpeech {
            id: value.id,
            message: value.message,
            owner: value.owner,
        }),
        p::ServerMessage::StallPlaces(value) => world(W::StallPlaces {
            state: value.state.into(),
            places: value.places.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::StallSign(value) => world(W::StallSign {
            owner: value.owner,
            open: value.open,
            style: value.style,
            title: value.title,
            board: value.board,
        }),
        p::ServerMessage::StallContents(value) => world(W::StallContents {
            owner: value.owner,
            open: value.open,
            code: value.code.into(),
            title: value.title,
            places: value.places.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::StallSold(value) => world(W::StallSold {
            buyer: value.buyer,
            item: value.item,
            count: value.count,
            price: value.price,
            received: value.received,
        }),
        p::ServerMessage::MallOpen(value) => world(W::MallOpen {
            balance: value.balance,
            offers: value.offers.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::MallBalance(value) => world(W::MallBalance {
            balance: value.balance,
        }),
        p::ServerMessage::MallClosed(value) => world(W::MallClosed {
            code: value.code.into(),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::FormChoiceOpen(value) => world(W::FormChoiceOpen {
            token: value.token,
            list: value.list,
            skill: value.skill,
            rows: value.rows,
        }),
        p::ServerMessage::FormChoiceClose(value) => world(W::FormChoiceClose {
            token: value.token,
            reason: value.reason.into(),
        }),
        p::ServerMessage::FortuneOpen(value) => world(W::FortuneOpen {
            npc: value.npc,
            token: value.token,
            cards: value.cards,
        }),
        p::ServerMessage::FortuneCard(value) => world(W::FortuneCard {
            token: value.token,
            fortune: value.fortune,
        }),
        p::ServerMessage::FortuneClose(value) => world(W::FortuneClose {
            token: value.token,
            reason: value.reason.into(),
        }),
        p::ServerMessage::ItemShowcase(value) => world(W::ItemShowcase {
            item: value.item,
            durability: value.durability,
            delay: value.delay,
            text: value.text.map(Into::into),
        }),
        p::ServerMessage::SealCandidates(value) => world(W::SealCandidates {
            mode: value.mode.into(),
            serial: value.serial,
            slots: value.slots.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::SealInfo(value) => world(W::SealInfo {
            serial: value.serial,
            character: value.character.into(),
            stats: value.stats.into_iter().map(Into::into).collect(),
            free_stat_points: value.free_stat_points,
            free_skill_points: value.free_skill_points,
            pages: value.pages.into_iter().map(Into::into).collect(),
            money: value.money,
            places: value.places.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::SealRecords(value) => world(W::SealRecords {
            full: value.full,
            records: value.records.into_iter().map(Into::into).collect(),
            removed: value.removed,
        }),
        p::ServerMessage::SaleBoardList(value) => world(W::SaleBoardList {
            kind: value.kind.into(),
            page: value.page,
            pages: value.pages,
            total: value.total,
            posts: value.posts.into_iter().map(Into::into).collect(),
            open: value.open,
            npc: value.npc,
        }),
        p::ServerMessage::FeatureOpen(value) => world(W::FeatureOpen {
            window: match value.window {
                p::FeatureWindow::Preview => m13::FeatureWindow::Preview,
                p::FeatureWindow::CharSeal => m13::FeatureWindow::CharSeal,
            },
            npc: value.npc,
            arg: value.arg,
        }),
        p::ServerMessage::NpcMenu(value) => world(W::NpcMenu {
            npc: value.npc,
            menu: value.menu,
            mall_shown: value.mall_shown,
        }),
        p::ServerMessage::ShopOpen(value) => world(W::ShopOpen {
            npc: value.npc,
            shop: value.shop,
            currency: value.currency,
            tax_percent: value.tax_percent,
            entries: value.entries.into_iter().map(Into::into).collect(),
            grant: value.grant.map(Into::into),
            pages: value.pages,
            page_size: value.page_size,
        }),
        p::ServerMessage::RepairOpen(value) => world(W::RepairOpen {
            npc: value.npc,
            price_percent: value.price_percent,
        }),
        p::ServerMessage::NpcWindowClose(value) => world(W::NpcWindowClose {
            npc: value.npc,
            window: value.window.into(),
            code: value.code.map(Into::into),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::StorageOpen(value) => world(W::StorageOpen {
            npc: value.npc,
            area: value.area,
            size: value.size,
            pages: value.pages,
            money: value.money,
            slots: value.slots.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::TradeAsked(value) => world(W::TradeAsked {
            from: value.from,
            name: value.name,
        }),
        p::ServerMessage::TradeState(value) => world(W::TradeState {
            state: value.state.into(),
            partner: value.partner.map(Into::into),
            decided_self: value.decided_self,
            decided_partner: value.decided_partner,
            reason: value.reason.map(Into::into),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::TradeOffers(value) => world(W::TradeOffers {
            side: value.side.into(),
            items: value.items.into_iter().map(Into::into).collect(),
            money: value.money,
        }),
        p::ServerMessage::ServiceOpen(value) => world(W::ServiceOpen {
            npc: value.npc,
            service: value.service,
        }),
        p::ServerMessage::ServiceResult(value) => world(W::ServiceResult {
            seq: value.seq,
            service: value.service,
            action: value.action.into(),
            code: value.code.into(),
            outcome: value.outcome,
            result: value.result.map(Into::into),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::ServiceEffect(value) => world(W::ServiceEffect {
            npc: value.npc,
            effect: value.effect,
        }),
        p::ServerMessage::SkillCastStart(value) => world(W::SkillCastStart {
            caster: value.caster,
            cast: value.cast,
            skill: value.skill,
            target: value.target,
            point: value.point,
            cast_time: value.cast_time,
            seq: value.seq,
        }),
        p::ServerMessage::SkillFire(value) => world(W::SkillFire {
            caster: value.caster,
            cast: value.cast,
            skill: value.skill,
            target: value.target,
            point: value.point,
            item: value.item,
            landing: value.landing,
            seq: value.seq,
            cooldown: value.cooldown,
        }),
        p::ServerMessage::SkillEffect(value) => world(W::SkillEffect {
            cast: value.cast,
            skill: value.skill,
            caster: value.caster,
            point: value.point,
            blocked: value.blocked,
            projectile: value.projectile,
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::SkillFailed(value) => world(W::SkillFailed {
            seq: value.seq,
            cast: value.cast,
            skill: value.skill,
            code: value.code.into(),
            detail: value.detail.map(Into::into),
            caster: value.caster,
        }),
        p::ServerMessage::SkillInterrupted(value) => world(W::SkillInterrupted {
            caster: value.caster,
            cast: value.cast,
            reason: value.reason.into(),
        }),
        p::ServerMessage::Cooldowns(value) => world(W::Cooldowns {
            full: value.full,
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::StatusUpdate(value) => world(W::StatusUpdate {
            full: value.full,
            set: value.set.into_iter().map(Into::into).collect(),
            removed: value.removed,
        }),
        p::ServerMessage::EntityStatuses(value) => world(W::EntityStatuses {
            id: value.id,
            statuses: value.statuses.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::SkillPoints(value) => world(W::SkillPoints {
            reason: value.reason.into(),
            free: value.free,
            pages: value.pages.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::SkillResetResult(value) => world(W::SkillResetResult {
            query: value.query,
            code: value.code.into(),
            price: value.price,
            free: value.free,
        }),
        p::ServerMessage::ClassChangeOffer(value) => world(W::ClassChangeOffer {
            npc: value.npc,
            code: value.code.into(),
            classes: value.classes,
        }),
        p::ServerMessage::ClassChangeResult(value) => world(W::ClassChangeResult {
            code: value.code.into(),
            class: value.class,
        }),
        p::ServerMessage::ClassChanged(value) => world(W::ClassChanged {
            id: value.id,
            class: value.class,
        }),
        p::ServerMessage::NpcDialog(value) => world(W::NpcDialog {
            npc: value.npc,
            token: value.token,
            style: value.style.into(),
            window: value.window,
            title: value.title.map(StringId),
            fallback_title: value.fallback_title.map(StringId),
            text: StringId(value.text),
            args: value.args,
            portrait: value.portrait,
            choices: value.choices.into_iter().map(Into::into).collect(),
            quest: value.quest.map(Into::into),
            close_after: value.close_after,
            sound: None, // Q-1154: map the appended wire field when available.
            // NQP-029 (Q-2070): absent and empty both mean no further pages.
            pages: value
                .pages
                .unwrap_or_default()
                .into_iter()
                .map(StringId)
                .collect(),
        }),
        p::ServerMessage::NpcPrompt(value) => world(W::NpcPrompt {
            npc: value.npc,
            token: value.token,
            text: StringId(value.text),
            args: value.args,
            kind: value.kind.into(),
            min: value.min,
            max: value.max,
            max_len: value.max_len,
        }),
        p::ServerMessage::NpcDialogClose(value) => world(W::NpcDialogClose {
            token: value.token,
            reason: value.reason.into(),
        }),
        p::ServerMessage::NpcQuestList(value) => world(W::NpcQuestList {
            npc: value.npc,
            title: value.title.map(StringId),
            text: StringId(value.text),
            args: value.args,
            quests: value.quests.into_iter().map(Into::into).collect(),
            more: value.more,
            extra: value.extra.into_iter().flatten().map(Into::into).collect(),
            portrait: value.portrait.unwrap_or(0),
        }),
        p::ServerMessage::StatResetResult(value) => world(W::StatResetResult {
            query: value.query,
            code: value.code.into(),
            price: value.price,
            free_points: value.free_points,
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::WarpList(value) => world(W::WarpList {
            token: value.token,
            source: value.source.into(),
            source_id: value.source_id,
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::WarpResult(value) => world(W::WarpResult {
            id: value.id,
            name: value.name.map(StringId),
            code: value.code.into(),
            args: value.args,
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::ObjectResult(value) => world(W::ObjectResult {
            event_id: value.event_id,
            service: value.service.into(),
            code: value.code.into(),
        }),
        p::ServerMessage::QuestList(value) => world(W::QuestList {
            part: value.part,
            parts: value.parts,
            records: value.records.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::QuestUpdate(value) => world(W::QuestUpdate {
            record: value.record.into(),
            deleted: value.deleted,
            reason: value.reason.into(),
        }),
        p::ServerMessage::QuestCounter(value) => world(W::QuestCounter {
            quest: value.quest,
            index: value.index,
            value: value.value,
        }),
        p::ServerMessage::QuestResult(value) => world(W::QuestResult {
            seq: value.seq,
            quest: value.quest,
            code: value.code.into(),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::QuestReward(value) => world(W::QuestReward {
            quest: value.quest,
            rewards: value.rewards.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::QuestMapOpen(value) => world(W::QuestMapOpen {
            location: value.location,
        }),
        p::ServerMessage::PartyInvited(value) => world(W::PartyInvited {
            from: value.from,
            name: value.name,
            level: value.level,
            class: value.class,
            expires: value.expires,
        }),
        p::ServerMessage::PartyRefused(value) => world(W::PartyRefused {
            name: value.name,
            code: value.code.into(),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::PartyMember(value) => world(W::PartyMember {
            member: value.member.into(),
        }),
        p::ServerMessage::PartyRemoved(value) => world(W::PartyRemoved {
            member: value.member,
            reason: value.reason.into(),
        }),
        p::ServerMessage::PartyDisbanded(value) => world(W::PartyDisbanded {
            reason: value.reason.into(),
        }),
        p::ServerMessage::PartyLeader(value) => world(W::PartyLeader { member: value.member }),
        p::ServerMessage::PartyVitals(value) => world(W::PartyVitals {
            vitals: value.vitals.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::PartyMemberInfo(value) => world(W::PartyMemberInfo {
            member: value.member,
            level: value.level,
            class: value.class,
            zone: value.zone,
            online: value.online,
            entity: value.entity,
        }),
        p::ServerMessage::PartyStatus(value) => world(W::PartyStatus {
            member: value.member,
            kind: value.kind,
            on: value.on,
        }),
        p::ServerMessage::PartyPositions(value) => world(W::PartyPositions {
            positions: value.positions.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::PartyInfo(value) => world(W::PartyInfo {
            party: value.party,
            leader: value.leader,
            loot: value.loot.into(),
            max_size: value.max_size,
        }),
        p::ServerMessage::PartyResult(value) => world(W::PartyResult {
            code: value.code.into(),
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::BoardList(value) => world(W::BoardList {
            page: value.page,
            pages: value.pages,
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::BoardResult(value) => world(W::BoardResult {
            action: value.action.into(),
            kind: value.kind.into(),
            code: value.code.into(),
        }),
        p::ServerMessage::BoardJoinAsked(value) => world(W::BoardJoinAsked {
            from: value.from,
            name: value.name,
            level: value.level,
            class: value.class,
        }),
        p::ServerMessage::BoardJoinDeclined(value) => world(W::BoardJoinDeclined {
            leader: value.leader,
            code: value.code.into(),
        }),
        p::ServerMessage::TownResult(value) => world(W::TownResult {
            seq: value.seq,
            code: value.code.into(),
        }),
        p::ServerMessage::MoneyBonus(value) => world(W::MoneyBonus {
            id: value.id,
            times: value.times,
        }),
        p::ServerMessage::StoryScene(value) => world(W::StoryScene { scene: value.scene }),
        p::ServerMessage::ClanCreateOpen(_) => world(W::ClanCreateOpen {}),
        p::ServerMessage::ClanInvited(value) => world(W::ClanInvited {
            invite: value.invite,
            clan: value.clan,
            inviter: value.inviter,
        }),
        p::ServerMessage::ClanMembers(value) => world(W::ClanMembers {
            max: value.max,
            members: value.members.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::ClanInfo(value) => world(W::ClanInfo {
            duty: value.duty,
            clan: value.clan.map(Into::into),
        }),
        p::ServerMessage::ClanEvent(value) => world(W::ClanEvent {
            kind: value.kind.into(),
            name: value.name,
            other: value.other,
            value: value.value,
        }),
        p::ServerMessage::ClanRelations(value) => world(W::ClanRelations {
            relations: value.relations.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::ClanTransferCandidates(value) => {
            world(W::ClanTransferCandidates { names: value.names })
        }
        p::ServerMessage::ClanPoints(value) => world(W::ClanPoints {
            ok: value.ok,
            counter: value.counter,
            points: value.points,
            method: value.method.into(),
        }),
        p::ServerMessage::ClanDonations(value) => world(W::ClanDonations {
            entries: value.entries.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::AllianceInvited(value) => world(W::AllianceInvited {
            invite: value.invite,
            clan: value.clan,
            chief: value.chief,
        }),
        p::ServerMessage::AllianceList(value) => world(W::AllianceList {
            leader: value.leader,
            clans: value.clans.into_iter().map(Into::into).collect(),
            notice: value.notice,
        }),
        p::ServerMessage::SymbolAllowed(value) => world(W::SymbolAllowed {
            code: value.code.into(),
            version: value.version,
            cost: value.cost,
        }),
        p::ServerMessage::ClanSymbol(value) => world(W::ClanSymbol {
            clan: value.clan,
            version: value.version,
            width: value.width,
            height: value.height,
            pixels: value.pixels,
        }),
        p::ServerMessage::ClanWarChallenged(value) => world(W::ClanWarChallenged {
            challenge: value.challenge,
            kind: value.kind.into(),
            clan: value.clan,
            chief: value.chief,
        }),
        p::ServerMessage::ClanWarState(value) => world(W::ClanWarState {
            kind: value.kind.into(),
            state: value.state.into(),
            opponent: value.opponent,
            opponent_name: value.opponent_name,
            result: value.result.map(Into::into),
            by_surrender: value.by_surrender,
            wins: value.wins,
            losses: value.losses,
        }),
        p::ServerMessage::EntitySocial(value) => world(W::EntitySocial {
            id: value.id,
            social: value.social.into(),
        }),
        p::ServerMessage::SocialResult(value) => world(W::SocialResult {
            action: value.action.into(),
            code: value.code.into(),
            name: value.name,
            amount: value.amount,
            ids: value.ids,
            detail: value.detail.map(Into::into),
        }),
        p::ServerMessage::EntityName(value) => world(W::EntityName {
            id: value.id,
            name: value.name,
        }),
        p::ServerMessage::FriendList(value) => world(W::FriendList {
            friends: value.friends.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::FriendStatus(value) => world(W::FriendStatus {
            name: value.name,
            old_name: value.old_name,
            online: value.online,
            party: value.party,
            removed: value.removed,
        }),
        p::ServerMessage::BlockList(value) => world(W::BlockList { names: value.names }),
        p::ServerMessage::MailNotify(value) => world(W::MailNotify {
            unread: value.unread,
            letters: value.letters,
            capacity: value.capacity,
            arrived: value.arrived,
        }),
        p::ServerMessage::MailList(value) => world(W::MailList {
            capacity: value.capacity,
            letters: value.letters.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::MailBody(value) => world(W::MailBody {
            id: value.id,
            text: value.text,
            item: value.item.map(Into::into),
        }),
        p::ServerMessage::RoomState(value) => world(W::RoomState {
            room: value.room,
            name: value.name,
            owner: value.owner,
            owner_id: value.owner_id,
            limit: value.limit,
            locked: value.locked,
            members: value.members,
        }),
        p::ServerMessage::RoomEvent(value) => world(W::RoomEvent {
            kind: value.kind.into(),
            name: value.name,
        }),
        p::ServerMessage::RoomLine(value) => world(W::RoomLine {
            from: value.from,
            text: value.text,
        }),
        p::ServerMessage::NameChangeOpen(value) => world(W::NameChangeOpen {
            ticket: value.ticket,
            kind: value.kind.into(),
            reason: value.reason.into(),
        }),
        p::ServerMessage::RankingPage(value) => world(W::RankingPage {
            ranking: value.ranking,
            page: value.page,
            pages: value.pages,
            computed: value.computed,
            entries: value.entries.into_iter().map(Into::into).collect(),
            own: value.own.map(Into::into),
        }),
        p::ServerMessage::WarState(value) => world(W::WarState {
            war: value.war,
            state: value.state.into(),
            zones: value.zones,
            seconds: value.seconds,
            winner: value.winner,
            last_winner: value.last_winner,
        }),
        p::ServerMessage::WarObjectives(value) => world(W::WarObjectives {
            war: value.war,
            owners: value.owners.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::WarObjectiveChange(value) => world(W::WarObjectiveChange {
            war: value.war,
            index: value.index,
            owner: value.owner,
        }),
        p::ServerMessage::WarScore(value) => world(W::WarScore {
            war: value.war,
            scores: value.scores.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::WarCounts(value) => world(W::WarCounts {
            war: value.war,
            zone: value.zone,
            counts: value.counts.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::Timer(value) => world(W::Timer {
            slot: value.slot,
            kind: value.kind,
            seconds: value.seconds,
            value: value.value,
        }),
        p::ServerMessage::EntityStanding(value) => world(W::EntityStanding {
            id: value.id,
            standing: value.standing.into(),
        }),
        p::ServerMessage::ZoneRules(value) => world(W::ZoneRules {
            zone: value.zone,
            hostility: value.hostility,
            trade_other_nations: value.trade_other_nations,
            talk_other_nations: value.talk_other_nations,
            tax_percent: value.tax_percent,
            flags: value.flags,
        }),
        p::ServerMessage::EventMarks(value) => world(W::EventMarks {
            war: value.war,
            npcs: value.npcs,
            player: value.player,
        }),
        p::ServerMessage::Board(value) => world(W::Board {
            npc: value.npc,
            sections: value.sections.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::StripItems(value) => world(W::StripItems {
            op: value.op.into(),
            items: value.items.into_iter().map(Into::into).collect(),
            keys: value.keys,
        }),
        p::ServerMessage::ServerClock(value) => world(W::ServerClock {
            utc: value.utc,
            offset_minutes: value.offset_minutes,
        }),
        p::ServerMessage::NoticeLines(value) => world(W::NoticeLines { lines: value.lines }),
        p::ServerMessage::EventJoinResult(value) => world(W::EventJoinResult {
            war: value.war,
            joined: value.joined,
            code: value.code.into(),
        }),
        p::ServerMessage::DuelState(value) => world(W::DuelState {
            state: value.state.into(),
            other: value.other,
            code: value.code.into(),
            result: value.result.map(Into::into),
        }),
        p::ServerMessage::ArenaList(value) => world(W::ArenaList {
            npc: value.npc,
            page: value.page,
            pages: value.pages,
            rooms: value.rooms.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::ArenaResult(value) => world(W::ArenaResult {
            op: value.op.into(),
            code: value.code.into(),
        }),
        p::ServerMessage::Lobby(value) => world(W::Lobby {
            room: value.room,
            name: value.name,
            manager: value.manager,
            kind: value.kind.into(),
            stadium: value.stadium,
            rule: value.rule,
            stake: value.stake,
            manager_is_you: value.manager_is_you,
        }),
        p::ServerMessage::LobbyMembers(value) => world(W::LobbyMembers {
            groups: value.groups.into_iter().map(Into::into).collect(),
        }),
        p::ServerMessage::LobbyResult(value) => world(W::LobbyResult {
            action: value.action.into(),
            code: value.code.into(),
        }),
        p::ServerMessage::LobbyChat(value) => world(W::LobbyChat {
            from: value.from,
            text: value.text,
        }),
        p::ServerMessage::LobbyBets(value) => world(W::LobbyBets {
            slots: value.slots.into_iter().map(Into::into).collect(),
            code: value.code.into(),
        }),
        p::ServerMessage::ReportResult(value) => world(W::ReportResult {
            code: value.code.into(),
        }),
        p::ServerMessage::Reported(value) => world(W::Reported {
            reporter: value.reporter,
            charge: value.charge,
            date: value.date,
        }),
        p::ServerMessage::ReportList(value) => world(W::ReportList {
            page: value.page,
            pages: value.pages,
            rows: value.rows.into_iter().map(Into::into).collect(),
            code: value.code.into(),
        }),
        p::ServerMessage::ReportVoteResult(value) => world(W::ReportVoteResult {
            report: value.report,
            code: value.code.into(),
        }),
        p::ServerMessage::Question(value) => world(W::Question {
            op: value.op.into(),
            name: value.name,
            text: value.text,
            count: value.count,
            code: value.code.map(Into::into),
        }),
        p::ServerMessage::RulerOpen(value) => world(W::RulerOpen {
            npc: value.npc,
            window: value.window.into(),
            ruler: value.ruler,
            treasury: value.treasury,
            fund: value.fund,
            is_ruler: value.is_ruler,
        }),
        p::ServerMessage::ElectionReply(value) => world(W::ElectionReply {
            op: value.op.into(),
            code: value.code.into(),
            phase: value.phase.map(Into::into),
            starts: value.starts,
            ends: value.ends,
            nominees: value.nominees.into_iter().map(Into::into).collect(),
            text: value.text,
        }),
        p::ServerMessage::ImpeachReply(value) => world(W::ImpeachReply {
            op: value.op.into(),
            code: value.code.into(),
            phase: value.phase.map(Into::into),
            ends: value.ends,
            names: value.names,
        }),
        p::ServerMessage::RulerCommandResult(value) => world(W::RulerCommandResult {
            command: value.command.into(),
            code: value.code.into(),
        }),
        p::ServerMessage::TreasuryReply(value) => world(W::TreasuryReply {
            op: value.op.into(),
            code: value.code.into(),
            amount: value.amount,
            rate: value.rate,
            text: value.text,
        }),
        p::ServerMessage::MapVoteReply(value) => world(W::MapVoteReply {
            npc: value.npc,
            op: value.op.into(),
            code: value.code.into(),
            closes_in: value.closes_in,
            zones: value.zones.into_iter().map(Into::into).collect(),
            voted: value.voted,
        }),
        p::ServerMessage::SiegeOpen(value) => world(W::SiegeOpen {
            npc: value.npc,
            window: value.window.into(),
            castle: value.castle,
            tax: value.tax,
        }),
        p::ServerMessage::SiegeReply(value) => world(W::SiegeReply {
            op: value.op.into(),
            code: value.code.into(),
            castle: value.castle,
            clans: value.clans.into_iter().map(Into::into).collect(),
            applicants: value.applicants,
            chosen: value.chosen,
            fee: value.fee,
            schedule: value.schedule.into_iter().map(Into::into).collect(),
            rates: value.rates.into_iter().map(Into::into).collect(),
            collected: value.collected,
            own_listed: value.own_listed,
        }),
        p::ServerMessage::CastleOwner(value) => world(W::CastleOwner {
            castle: value.castle,
            owner: value.owner.map(Into::into),
        }),
        p::ServerMessage::CloakList(value) => world(W::CloakList {
            npc: value.npc,
            cloaks: value.cloaks.into_iter().map(Into::into).collect(),
            tint_points: value.tint_points,
        }),
        p::ServerMessage::CloakResult(value) => world(W::CloakResult {
            cloak: value.cloak,
            code: value.code.into(),
        }),
        p::ServerMessage::RoomEventState(value) => world(W::RoomEventState {
            event: value.event,
            phase: value.phase.into(),
            code: value.code.into(),
            joined: value.joined,
            scores: value.scores.into_iter().map(Into::into).collect(),
            winner: value.winner,
            seconds: value.seconds,
        }),
        // cs-net consumes these before delivering application messages.
        p::ServerMessage::Ping(_) | p::ServerMessage::Pong(_) => return Ok(None),
    };
    Ok(Some(event))
}

fn spawn(value: p::EntitySpawn) -> Result<w::ServerMessage, &'static str> {
    let player = value.kind == p::EntityKind::Player;
    if value.player.is_some() != player
        || value.social.is_some() != player
        || (value.standing.is_some() && !player)
        || (value.arrival.is_some() && !player)
        || (value.companion.is_some() && value.kind != p::EntityKind::Npc)
        || (value.npc_type.is_some() && !matches!(value.kind, p::EntityKind::Npc | p::EntityKind::Monster))
    {
        return Err("EntitySpawn kind and optional fields");
    }
    Ok(w::ServerMessage::EntitySpawn {
        id: value.id,
        kind: value.kind.into(),
        template: value.template,
        name: value.name,
        position: value.position,
        heading: value.heading,
        nation: value.nation,
        level: value.level,
        hp_pct: percent(value.hp_pct, "EntitySpawn.hp_pct")?,
        state: value.state,
        appearance: value.appearance,
        equipment: value.equipment.into_iter().map(Into::into).collect(),
        zone_object: value.zone_object,
        form: value.form,
        player: value.player.map(Into::into),
        wear: wear(value.wear)?,
        social: value.social.map(Into::into),
        standing: value.standing.map(Into::into),
        companion: value.companion.map(Into::into),
        reach_radius: value.reach_radius,
        arrival: value.arrival.map(|kind| match kind {
            p::ArrivalKind::Respawn => w::ArrivalKind::Respawn,
            p::ArrivalKind::Enter => w::ArrivalKind::Enter,
        }),
        npc_type: value.npc_type,
    })
}

fn percent(value: u8, field: &'static str) -> Result<u8, &'static str> {
    (value <= 100).then_some(value).ok_or(field)
}

fn wear(entries: Option<Vec<p::WearEntry>>) -> Result<Option<Vec<w::SlotWear>>, &'static str> {
    entries
        .map(|entries| {
            entries
                .into_iter()
                .map(|entry| {
                    Ok(w::SlotWear {
                        slot: entry.slot,
                        percent: percent(entry.percent, "WearEntry.percent")?,
                    })
                })
                .collect()
        })
        .transpose()
}

impl From<p::WorldSummary> for f::WorldSummary {
    fn from(value: p::WorldSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            population: value.population.into(),
            status: value.status.into(),
            characters: value.characters,
        }
    }
}

impl From<p::RulerSummary> for f::WorldRuler {
    fn from(value: p::RulerSummary) -> Self {
        Self {
            world: value.world,
            nation: value.nation,
            name: value.name,
            introduction: value.introduction,
        }
    }
}

impl From<p::CharSummary> for f::CharacterSummary {
    fn from(value: p::CharSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            nation: value.nation,
            race: value.race,
            class: value.class,
            level: value.level,
            zone: value.zone,
            appearance: value.appearance,
            equipment: value.equipment.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<p::CharState> for w::CharState {
    fn from(value: p::CharState) -> Self {
        Self {
            id: value.id,
            name: value.name,
            nation: value.nation,
            race: value.race,
            class: value.class,
            level: value.level,
            zone: value.zone,
            appearance: value.appearance,
            equipment: value.equipment.into_iter().map(Into::into).collect(),
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
            stats: value.stats.into_iter().map(Into::into).collect(),
            experience: value.experience,
            experience_next: value.experience_next,
            flags: value.flags,
            social: value.social.map(Into::into),
        }
    }
}

impl From<p::EquipmentEntry> for f::EquippedItem {
    fn from(value: p::EquipmentEntry) -> Self {
        Self {
            slot: value.slot,
            item: value.item,
        }
    }
}

impl From<p::StatValue> for w::StatValue {
    fn from(value: p::StatValue) -> Self {
        Self {
            id: value.id,
            value: value.value,
        }
    }
}

impl From<p::PlayerLooks> for w::SpawnPlayer {
    fn from(value: p::PlayerLooks) -> Self {
        Self {
            race: value.race,
            class: value.class,
        }
    }
}

impl From<p::Standing> for w::Standing {
    fn from(value: p::Standing) -> Self {
        Self {
            title: value.title,
            flags: value.flags,
        }
    }
}

impl From<p::EntityCompanion> for w::SpawnCompanion {
    fn from(value: p::EntityCompanion) -> Self {
        Self {
            owner: value.owner,
            role: value.role.into(),
            kind: value.kind,
        }
    }
}

impl From<p::LevelExperience> for w::LevelExperience {
    fn from(value: p::LevelExperience) -> Self {
        Self {
            experience: value.experience,
            experience_next: value.experience_next,
        }
    }
}

impl From<p::ChatSender> for w::ChatSender {
    fn from(value: p::ChatSender) -> Self {
        Self {
            nation: value.nation,
            gm: value.gm,
        }
    }
}

impl From<p::ClanMember> for social::ClanMember {
    fn from(value: p::ClanMember) -> Self {
        Self {
            name: value.name,
            duty: value.duty,
            level: value.level,
            class: value.class,
            online: value.online,
            // CSC-025 (Q-2425): the fields the server's protocol change adds.
            last_online: value.last_online,
            note: value.note,
        }
    }
}

impl From<p::ClanRecord> for social::ClanRecord {
    fn from(value: p::ClanRecord) -> Self {
        Self {
            id: value.id,
            name: value.name,
            nation: value.nation,
            tier: value.tier,
            grade: value.grade,
            ranking: value.ranking,
            points: value.points,
            members: value.members,
            member_max: value.member_max,
            alliance: value.alliance,
            alliance_leader: value.alliance_leader,
            symbol: value.symbol,
            notice: value.notice,
            method: value.method.into(),
            cloak: value.cloak,
            cloak_colour: value.cloak_colour,
            wins: value.wins,
            losses: value.losses,
        }
    }
}

impl From<p::ClanRelation> for social::ClanRelation {
    fn from(value: p::ClanRelation) -> Self {
        Self {
            clan: value.clan,
            kind: value.kind.into(),
        }
    }
}

impl From<p::ClanDonation> for social::ClanDonation {
    fn from(value: p::ClanDonation) -> Self {
        Self {
            name: value.name,
            donated: value.donated,
        }
    }
}

impl From<p::AllianceClan> for social::AllianceClan {
    fn from(value: p::AllianceClan) -> Self {
        Self {
            clan: value.clan,
            name: value.name,
            members: value.members,
            symbol: value.symbol,
            officers: value
                .officers
                .into_iter()
                .map(|officer| social::AllianceOfficer {
                    name: officer.name,
                    duty: officer.duty,
                })
                .collect(),
        }
    }
}

impl From<p::FriendEntry> for social::FriendEntry {
    fn from(value: p::FriendEntry) -> Self {
        Self {
            name: value.name,
            online: value.online,
            party: value.party,
        }
    }
}

impl From<p::LetterItem> for social::LetterItem {
    fn from(value: p::LetterItem) -> Self {
        Self {
            item: value.item,
            count: value.count,
        }
    }
}

impl From<p::LetterHead> for social::LetterHead {
    fn from(value: p::LetterHead) -> Self {
        Self {
            id: value.id,
            kind: value.kind.into(),
            from: value.from,
            subject: value.subject,
            sent: value.sent,
            expires: value.expires,
            read: value.read,
            money: value.money,
            item: value.item.map(Into::into),
        }
    }
}

impl From<social::MailAttachment> for p::MailAttachment {
    fn from(value: social::MailAttachment) -> Self {
        Self {
            pos: value.pos.into(),
            count: value.count,
        }
    }
}

impl From<p::RankClan> for social::RankClan {
    fn from(value: p::RankClan) -> Self {
        Self {
            id: value.id,
            name: value.name,
            symbol: value.symbol,
        }
    }
}

impl From<p::RankEntry> for social::RankEntry {
    fn from(value: p::RankEntry) -> Self {
        Self {
            place: value.place,
            nation: value.nation,
            name: value.name,
            clan: value.clan.map(Into::into),
            score: value.score,
            change: value.change,
        }
    }
}

impl From<p::OwnRank> for social::OwnRank {
    fn from(value: p::OwnRank) -> Self {
        Self {
            place: value.place,
            score: value.score,
            change: value.change,
        }
    }
}

impl From<p::SocialTag> for f::SocialTag {
    fn from(value: p::SocialTag) -> Self {
        Self {
            clan: value.clan.map(Into::into),
            mark: value.mark,
            room: value.room.map(Into::into),
        }
    }
}

impl From<p::SocialClan> for f::SocialClan {
    fn from(value: p::SocialClan) -> Self {
        Self {
            id: value.id,
            name: value.name,
            duty: value.duty,
            tier: value.tier,
            grade: value.grade,
            alliance: value.alliance,
            symbol: value.symbol,
            cloak: value.cloak,
            cloak_colour: value.cloak_colour,
            // The protocol on main does not carry the ranking place yet.
            place: None,
        }
    }
}

impl From<p::SocialRoom> for f::SocialRoom {
    fn from(value: p::SocialRoom) -> Self {
        Self {
            room: value.room,
            title: value.title,
            locked: value.locked,
        }
    }
}

impl From<p::Pos> for w::Pos {
    fn from(value: p::Pos) -> Self {
        Self {
            area: value.area,
            index: value.index,
        }
    }
}

impl From<p::AreaSize> for w::AreaSize {
    fn from(value: p::AreaSize) -> Self {
        Self {
            area: value.area,
            size: value.size,
        }
    }
}

impl From<p::ItemSlot> for w::ItemSlot {
    fn from(value: p::ItemSlot) -> Self {
        Self {
            pos: value.pos.into(),
            inst: value.inst.into(),
        }
    }
}

impl From<p::ItemInst> for w::ItemInst {
    fn from(value: p::ItemInst) -> Self {
        Self {
            serial: value.serial,
            item: value.item,
            count: value.count,
            durability: value.durability,
            state: value.state,
            expires: value.expires,
            props: value.props.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<p::ItemProp> for w::ItemProp {
    fn from(value: p::ItemProp) -> Self {
        Self {
            id: value.id,
            value: value.value,
        }
    }
}

impl From<p::SlotChange> for w::SlotChange {
    fn from(value: p::SlotChange) -> Self {
        Self {
            pos: value.pos.into(),
            inst: value.inst.map(Into::into),
        }
    }
}

impl From<p::InventoryWeight> for w::InventoryWeight {
    fn from(value: p::InventoryWeight) -> Self {
        Self {
            weight: value.weight,
            capacity: value.capacity,
        }
    }
}

impl From<p::SkillHit> for w::SkillHit {
    fn from(value: p::SkillHit) -> Self {
        Self {
            target: value.target,
            result: value.result.into(),
            hp: value.hp,
            mp: value.mp,
            hp_pct: value.hp_pct,
        }
    }
}

impl From<p::CooldownEntry> for w::CooldownEntry {
    fn from(value: p::CooldownEntry) -> Self {
        Self {
            key: value.key.into(),
            id: value.id,
            remaining: value.remaining,
            total: value.total,
        }
    }
}

impl From<p::StatusEntry> for w::StatusEntry {
    fn from(value: p::StatusEntry) -> Self {
        Self {
            instance: value.instance,
            status: value.status,
            skill: value.skill,
            item: value.item,
            beneficial: value.beneficial,
            remaining: value.remaining,
            total: value.total,
            cancellable: value.cancellable,
            form: value.form,
            extended: value.extended,
        }
    }
}

impl From<p::EntityStatus> for w::EntityStatus {
    fn from(value: p::EntityStatus) -> Self {
        Self {
            status: value.status,
            skill: value.skill,
        }
    }
}

impl From<p::SkillPagePoints> for w::SkillPagePoints {
    fn from(value: p::SkillPagePoints) -> Self {
        Self {
            page: value.page,
            points: value.points,
        }
    }
}

impl From<p::FamiliarRecord> for m13::FamiliarRecord {
    fn from(value: p::FamiliarRecord) -> Self {
        Self {
            serial: value.serial,
            kind: value.kind,
            name: value.name,
            level: value.level,
            progress: value.progress,
            satiety: value.satiety,
        }
    }
}

impl From<p::StallPlace> for m13::StallPlace {
    fn from(value: p::StallPlace) -> Self {
        Self {
            place: value.place,
            inst: value.inst.into(),
            price: value.price,
        }
    }
}

impl From<p::StallOwnPlace> for m13::StallOwnPlace {
    fn from(value: p::StallOwnPlace) -> Self {
        Self {
            place: value.place,
            at: value.at.into(),
            serial: value.serial,
            count: value.count,
            price: value.price,
        }
    }
}

impl From<p::MallOffer> for m13::MallOffer {
    fn from(value: p::MallOffer) -> Self {
        Self {
            offer: value.offer,
            item: value.item,
            count: value.count,
            price: value.price,
            page: value.page,
            place: value.place,
            state: value.state,
            lifetime: value.lifetime,
            left: value.left,
        }
    }
}

impl From<p::SealRecord> for m13::SealRecord {
    fn from(value: p::SealRecord) -> Self {
        Self {
            serial: value.serial,
            name: value.name,
            nation: value.nation,
            race: value.race,
            class: value.class,
            level: value.level,
            progress: value.progress,
        }
    }
}

impl From<p::SealPlace> for m13::SealPlace {
    fn from(value: p::SealPlace) -> Self {
        Self {
            pos: value.pos.into(),
            item: value.item,
            count: value.count,
            durability: value.durability,
            state: value.state,
        }
    }
}

impl From<p::SealCandidate> for m13::SealCandidate {
    fn from(value: p::SealCandidate) -> Self {
        Self {
            slot: value.slot,
            character: value.character.map(Into::into),
            selectable: value.selectable,
        }
    }
}

impl From<p::SealSkillPage> for m13::SealSkillPage {
    fn from(value: p::SealSkillPage) -> Self {
        Self {
            page: value.page,
            points: value.points,
        }
    }
}

impl From<p::SalePost> for m13::SalePost {
    fn from(value: p::SalePost) -> Self {
        Self {
            post: value.post,
            owner: value.owner,
            name: value.name,
            title: value.title,
            memo: value.memo,
            price: value.price,
        }
    }
}

impl From<p::ItemDetail> for w::ItemDetail {
    fn from(value: p::ItemDetail) -> Self {
        Self {
            text: StringId(value.text),
            args: value.args,
        }
    }
}

impl From<p::LootEntry> for w::LootEntry {
    fn from(value: p::LootEntry) -> Self {
        Self {
            index: value.index,
            item: value.item,
            count: value.count,
        }
    }
}

impl From<p::ShopEntry> for w::ShopEntry {
    fn from(value: p::ShopEntry) -> Self {
        Self {
            item: value.item,
            page: value.page,
            place: value.place,
            price: value.price,
            stock: value.stock,
        }
    }
}

impl From<p::ShopGrant> for w::ShopGrant {
    fn from(value: p::ShopGrant) -> Self {
        Self {
            state: value.state,
            lifetime: value.lifetime,
        }
    }
}

impl From<p::TradePartner> for w::TradePartner {
    fn from(value: p::TradePartner) -> Self {
        Self {
            id: value.id,
            name: value.name,
        }
    }
}

impl From<p::TradeEntry> for w::TradeEntry {
    fn from(value: p::TradeEntry) -> Self {
        Self {
            index: value.index,
            inst: value.inst.into(),
        }
    }
}

impl From<p::ServiceItem> for w::ServiceItem {
    fn from(value: p::ServiceItem) -> Self {
        Self {
            pos: value.pos.map(Into::into),
            inst: value.inst.into(),
        }
    }
}

impl From<p::DialogChoice> for npc::DialogChoice {
    fn from(value: p::DialogChoice) -> Self {
        Self {
            label: StringId(value.label),
            args: value.args,
        }
    }
}

impl From<p::DialogQuest> for npc::DialogQuest {
    fn from(value: p::DialogQuest) -> Self {
        Self {
            quest: value.quest,
            step: value.step,
            variant: value.variant,
        }
    }
}

impl From<p::NpcQuest> for npc::NpcQuest {
    fn from(value: p::NpcQuest) -> Self {
        Self {
            quest: value.quest,
            status: value.status.map(Into::into),
        }
    }
}

impl From<p::WarpEntry> for npc::WarpEntry {
    fn from(value: p::WarpEntry) -> Self {
        Self {
            id: value.id,
            name: StringId(value.name),
            notice: value.notice.map(StringId),
            price: value.price,
            zone: value.zone,
            min_level: value.min_level,
        }
    }
}

impl From<p::QuestRecord> for npc::QuestRecord {
    fn from(value: p::QuestRecord) -> Self {
        Self {
            quest: value.quest,
            status: value.status.into(),
            step: value.step,
            variant: value.variant,
            counters: value.counters,
            completions: value.completions,
            completed_at: value.completed_at,
        }
    }
}

impl From<p::QuestRewardEntry> for npc::QuestRewardEntry {
    fn from(value: p::QuestRewardEntry) -> Self {
        Self {
            kind: value.kind.into(),
            item: value.item,
            count: value.count,
        }
    }
}

impl From<p::Member> for npc::Member {
    fn from(value: p::Member) -> Self {
        Self {
            id: value.id,
            entity: value.entity,
            name: value.name,
            leader: value.leader,
            level: value.level,
            class: value.class,
            race: value.race,
            nation: value.nation,
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
            zone: value.zone,
            online: value.online,
        }
    }
}

impl From<p::PartyVital> for npc::PartyVital {
    fn from(value: p::PartyVital) -> Self {
        Self {
            member: value.member,
            hp: value.hp,
            hp_max: value.hp_max,
            mp: value.mp,
            mp_max: value.mp_max,
        }
    }
}

impl From<p::PartyPosition> for npc::PartyPosition {
    fn from(value: p::PartyPosition) -> Self {
        Self {
            member: value.member,
            zone: value.zone,
            x: value.x,
            z: value.z,
        }
    }
}

impl From<p::BoardEntry> for npc::BoardEntry {
    fn from(value: p::BoardEntry) -> Self {
        Self {
            owner: value.owner,
            name: value.name,
            kind: value.kind.into(),
            level: value.level,
            class: value.class,
            wanted: value.wanted,
            zone: value.zone,
            members: value.members,
            nation: value.nation,
            message: value.message,
        }
    }
}

impl From<p::Text> for scenes::Text {
    fn from(value: p::Text) -> Self {
        match value {
            p::Text::Str(value) => Self::Str {
                id: StringId(value.id),
                args: value.args,
            },
            p::Text::Literal(text) => Self::Literal { text },
        }
    }
}

impl From<p::ObjectiveOwner> for war::ObjectiveOwner {
    fn from(value: p::ObjectiveOwner) -> Self {
        Self {
            index: value.index,
            owner: value.owner,
        }
    }
}

impl From<p::NationScore> for war::NationScore {
    fn from(value: p::NationScore) -> Self {
        Self {
            nation: value.nation,
            score: value.score,
        }
    }
}

impl From<p::NationCount> for war::NationCount {
    fn from(value: p::NationCount) -> Self {
        Self {
            nation: value.nation,
            players: value.players,
        }
    }
}

impl From<p::BoardRow> for war::BoardRow {
    fn from(value: p::BoardRow) -> Self {
        Self {
            row: value.row,
            name: value.name,
            clan: value.clan.map(Into::into),
            value: value.value,
        }
    }
}

impl From<p::BoardSection> for war::BoardSection {
    fn from(value: p::BoardSection) -> Self {
        Self {
            section: value.section,
            rows: value.rows.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<p::StripItem> for scenes::StripItem {
    fn from(value: p::StripItem) -> Self {
        Self {
            key: value.key,
            style: value.style,
            order: value.order,
            label: value.label.into(),
            text: value.text.into(),
            minutes: value.minutes,
        }
    }
}

impl From<p::ArenaRoom> for war::ArenaRoom {
    fn from(value: p::ArenaRoom) -> Self {
        Self {
            room: value.room,
            kind: value.kind.into(),
            state: value.state.into(),
            locked: value.locked,
            name: value.name,
            manager: value.manager,
        }
    }
}

impl From<p::LobbyMember> for war::LobbyMember {
    fn from(value: p::LobbyMember) -> Self {
        Self {
            name: value.name,
            first: value.first,
            ready: value.ready,
        }
    }
}

impl From<p::LobbyGroup> for war::LobbyGroup {
    fn from(value: p::LobbyGroup) -> Self {
        Self {
            group: value.group,
            ready: value.ready,
            members: value.members.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<p::BetSlot> for war::BetSlot {
    fn from(value: p::BetSlot) -> Self {
        Self {
            slot: value.slot,
            item: value.item,
            count: value.count,
        }
    }
}

impl From<p::ReportRow> for war::ReportRow {
    fn from(value: p::ReportRow) -> Self {
        Self {
            report: value.report,
            name: value.name,
            reporter: value.reporter,
            consents: value.consents,
            objections: value.objections,
            date: value.date,
            charge: value.charge,
            mine: value.mine,
        }
    }
}

impl From<p::ElectionNominee> for war::ElectionNominee {
    fn from(value: p::ElectionNominee) -> Self {
        Self {
            name: value.name,
            clan: value.clan.map(Into::into),
        }
    }
}

impl From<p::MapVotes> for war::MapVotes {
    fn from(value: p::MapVotes) -> Self {
        Self {
            zone: value.zone,
            votes: value.votes,
        }
    }
}

impl From<p::SiegeClan> for war::SiegeClan {
    fn from(value: p::SiegeClan) -> Self {
        Self {
            clan: value.clan.into(),
            nation: value.nation,
            members: value.members,
        }
    }
}

impl From<p::SiegeSchedule> for war::SiegeSchedule {
    fn from(value: p::SiegeSchedule) -> Self {
        Self {
            kind: value.kind.into(),
            weekday: value.weekday,
            minute: value.minute,
        }
    }
}

impl From<p::SiegeRate> for war::SiegeRate {
    fn from(value: p::SiegeRate) -> Self {
        Self {
            town: value.town,
            rate: value.rate,
        }
    }
}

impl From<p::CloakOffer> for war::CloakOffer {
    fn from(value: p::CloakOffer) -> Self {
        Self {
            cloak: value.cloak,
            price: value.price,
            clan_points: value.clan_points,
        }
    }
}

impl From<p::ClanTag> for war::ClanTag {
    fn from(value: p::ClanTag) -> Self {
        Self {
            clan: value.clan,
            name: value.name,
            symbol: value.symbol,
        }
    }
}

impl From<w::Pos> for p::Pos {
    fn from(value: w::Pos) -> Self {
        Self {
            area: value.area,
            index: value.index,
        }
    }
}

impl From<w::ServiceInput> for p::ServiceInput {
    fn from(value: w::ServiceInput) -> Self {
        Self {
            role: value.role,
            pos: value.pos.into(),
            serial: value.serial,
            count: value.count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eng_092_f4_preserves_fifo_across_the_dispatch_cap() {
        use crate::front::{
            FrontOptions, FrontRuntime, SessionPort, roles::FrontContent, session::SessionError,
        };
        use cs_engine::{
            clock::FrameClock,
            frame::{FrameHost, FrameStep},
        };
        use cs_profile::{
            Profile,
            engine::{engine_tables, profile_schema},
        };
        use std::{io::Cursor, time::Duration};

        struct MemoryPort {
            bytes: Cursor<Vec<u8>>,
            reader: p::FrameReader,
        }

        impl SessionPort for MemoryPort {
            fn connect(&mut self, _: f::SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
                unreachable!("the fixture is already connected")
            }

            fn send(&mut self, _: f::SessionRole, _: f::ClientMessage) -> Result<(), SessionError> {
                unreachable!("server-list updates have no response")
            }

            fn close(&mut self, _: f::SessionRole) {}

            fn poll(&mut self) -> Option<SessionEvent> {
                let start = self.bytes.position() as usize;
                let mut input = self.bytes.get_ref().get(start..).unwrap();
                let before = input.len();
                let frame = self.reader.read(&mut input).unwrap()?;
                self.bytes.set_position((start + before - input.len()) as u64);
                let wire =
                    p::ServerMessage::decode(frame.id, &frame.body, p::PROTOCOL_VERSION.minor).unwrap();
                received(f::SessionRole::Login, wire).unwrap()
            }
        }

        let direction = p::Direction::ServerToClient;
        let writer = p::FrameWriter::new(direction, p::DEFAULT_CLIENT_FRAME_LIMIT);
        let mut bytes = Vec::new();
        for id in 1..=2_001 {
            let wire = p::ServerMessage::ServerList(p::ServerList {
                worlds: vec![p::WorldSummary {
                    id,
                    name: "Fixture".into(),
                    population: p::WorldPopulation::Low,
                    status: p::WorldStatus::Open,
                    characters: 0,
                }],
                rulers: None,
            });
            let body = wire.encode(p::PROTOCOL_VERSION.minor).unwrap();
            bytes.extend(writer.write(wire.id(), &body).unwrap());
        }
        let port = MemoryPort {
            bytes: Cursor::new(bytes),
            reader: p::FrameReader::new(direction, p::DEFAULT_CLIENT_FRAME_LIMIT),
        };
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(profile.clone()).unwrap();
        let mut front =
            FrontRuntime::new(FrontOptions::default(), profile, Ok(content), Box::new(port)).unwrap();
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));

        for id in [2_000, 2_001] {
            let time = clock.begin();
            front.step(FrameStep::Begin, time);
            front.step(FrameStep::Network, time);
            assert_eq!(front.worlds().first().map(|world| world.id), Some(id));
        }
    }

    #[test]
    fn t_ent_08_maps_both_wire_arrivals() {
        for (seed, expected) in [
            (
                include_bytes!(
                    "../../../cs-proto/fuzz/corpus/message_decode/audit4_0303_player_arrival_enter"
                ),
                w::ArrivalKind::Enter,
            ),
            (
                include_bytes!(
                    "../../../cs-proto/fuzz/corpus/message_decode/audit4_0303_player_arrival_respawn"
                ),
                w::ArrivalKind::Respawn,
            ),
        ] {
            let wire = p::ServerMessage::decode(0x0303, &seed[4..], 0).unwrap();
            let mapped = received(f::SessionRole::World, wire).unwrap();
            assert!(matches!(
                mapped,
                Some(SessionEvent::WorldMessage(w::ServerMessage::EntitySpawn {
                    kind: w::EntityKind::Player,
                    arrival: Some(kind),
                    ..
                })) if kind == expected
            ));
        }
    }

    /// WAR-086, WKC-080 (Q-2533): `Reported` reaches the client with the reporter, the charge and the date as sent.
    #[test]
    fn q_2533_maps_the_reporter_the_charge_and_the_date_of_reported() {
        let wire = p::ServerMessage::Reported(p::Reported {
            reporter: "Witness".into(),
            charge: "Late".into(),
            date: u64::MAX,
        });
        let body = wire.encode(0).unwrap();
        let wire = p::ServerMessage::decode(wire.id(), &body, 0).unwrap();
        assert!(matches!(
            received(f::SessionRole::World, wire).unwrap(),
            Some(SessionEvent::WorldMessage(w::ServerMessage::Reported { reporter, charge, date }))
                if reporter == "Witness" && charge == "Late" && date == u64::MAX
        ));
    }

    /// SKS-038, SKC-054 (Q-2650): `SkillEffect.projectile` survives the wire and reaches the client as sent, present or
    /// absent.
    #[test]
    fn q_2650_maps_the_projectile_of_skill_effect_with_and_without_it() {
        for projectile in [None, Some(0), Some(2)] {
            let wire = p::ServerMessage::SkillEffect(p::SkillEffect {
                cast: 9,
                skill: 3,
                caster: Some(4),
                point: None,
                blocked: true,
                projectile,
                entries: Vec::new(),
            });
            let body = wire.encode(0).unwrap();
            let wire = p::ServerMessage::decode(wire.id(), &body, 0).unwrap();
            assert!(
                matches!(
                    received(f::SessionRole::World, wire).unwrap(),
                    Some(SessionEvent::WorldMessage(w::ServerMessage::SkillEffect {
                        cast: 9,
                        blocked: true,
                        projectile: mapped,
                        ..
                    })) if mapped == projectile
                ),
                "{projectile:?}"
            );
        }
    }

    /// MSG-001 (Q-1749): `EntitySpawn.npc_type` survives the wire and reaches the client's spawn as sent, present or
    /// absent, for npc and monster kinds; on a player it is a protocol error.
    #[test]
    fn q_1749_maps_the_wire_npc_type_with_and_without_it() {
        let spawn = |kind, npc_type| p::EntitySpawn {
            id: 7,
            kind,
            template: 3,
            name: "Fixture".into(),
            position: [1.0, 0.0, 2.0],
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state: 0,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: Some(1.0),
            arrival: None,
            npc_type,
        };
        for (kind, npc_type) in [
            (p::EntityKind::Npc, Some(9)),
            (p::EntityKind::Monster, Some(0)),
            (p::EntityKind::Npc, None),
            (p::EntityKind::Monster, None),
        ] {
            let wire = p::ServerMessage::EntitySpawn(spawn(kind, npc_type));
            let body = wire.encode(p::PROTOCOL_VERSION.minor).unwrap();
            let decoded = p::ServerMessage::decode(wire.id(), &body, p::PROTOCOL_VERSION.minor).unwrap();
            let mapped = received(f::SessionRole::World, decoded).unwrap();
            assert!(
                matches!(
                    mapped,
                    Some(SessionEvent::WorldMessage(w::ServerMessage::EntitySpawn { npc_type: mapped, .. }))
                        if mapped == npc_type
                ),
                "{kind:?} {npc_type:?}"
            );
        }
        let player = p::EntitySpawn {
            player: Some(p::PlayerLooks { race: 1, class: 1 }),
            social: Some(p::SocialTag {
                clan: None,
                mark: 0,
                room: None,
            }),
            reach_radius: None,
            ..spawn(p::EntityKind::Player, Some(9))
        };
        assert_eq!(
            super::spawn(player).err(),
            Some("EntitySpawn kind and optional fields")
        );
    }

    #[test]
    fn t_nqs_02_maps_wire_fallback_title_separately_from_explicit_title() {
        let seed = include_bytes!(
            "../../../cs-proto/fuzz/corpus/message_decode/audit4_0a01_npc_dialog_fallback_title"
        );
        let wire = p::ServerMessage::decode(0x0a01, &seed[4..], 0).unwrap();
        let mapped = received(f::SessionRole::World, wire).unwrap();
        assert!(matches!(
            mapped,
            Some(SessionEvent::WorldMessage(w::ServerMessage::NpcDialog {
                title: None,
                fallback_title: Some(title),
                ..
            })) if title.as_str() == "npc.title"
        ));
    }

    /// NQP-029 (Q-2070): the trailing `pages` maps to the dialogue's pages; absent maps to none.
    #[test]
    fn nqp_029_maps_wire_pages_and_absent_pages_to_none() {
        let seed = include_bytes!("../../../cs-proto/fuzz/corpus/message_decode/q2070_0a01_npc_dialog_pages");
        let p::ServerMessage::NpcDialog(mut wire) = p::ServerMessage::decode(0x0a01, &seed[4..], 0).unwrap()
        else {
            panic!("NpcDialog seed")
        };
        let pages =
            |wire: p::NpcDialog| match received(f::SessionRole::World, p::ServerMessage::NpcDialog(wire)) {
                Ok(Some(SessionEvent::WorldMessage(w::ServerMessage::NpcDialog { pages, .. }))) => pages
                    .iter()
                    .map(|page| page.as_str().to_owned())
                    .collect::<Vec<_>>(),
                other => panic!("{other:?}"),
            };
        let sent = wire.pages.clone().unwrap_or_default();
        assert!(!sent.is_empty());
        assert_eq!(pages(wire.clone()), sent);
        wire.pages = None;
        assert!(pages(wire.clone()).is_empty());
        wire.pages = Some(Vec::new());
        assert!(pages(wire).is_empty());
    }

    #[test]
    fn m13_maps_every_server_message_to_a_world_event() {
        let corpus =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-proto/fuzz/corpus/message_decode");
        let mut mapped = 0;
        for file in std::fs::read_dir(corpus).unwrap() {
            let file = file.unwrap();
            if !file.file_name().to_string_lossy().starts_with("m13_") {
                continue;
            }
            let bytes = std::fs::read(file.path()).unwrap();
            let [lo, hi, 0, 0, body @ ..] = bytes.as_slice() else {
                panic!("invalid M13 seed: {:?}", file.path());
            };
            let id = u16::from_le_bytes([*lo, *hi]);
            if let Some(info) = p::server_message_info(id) {
                let wire = p::ServerMessage::decode(id, body, 0).unwrap();
                assert!(
                    matches!(
                        received(f::SessionRole::World, wire),
                        Ok(Some(SessionEvent::WorldMessage(_)))
                    ),
                    "{}",
                    info.name,
                );
                mapped += 1;
            }
        }
        assert_eq!(mapped, 27);
    }

    #[test]
    fn m13_counts_local_values_without_a_client_wire_representation() {
        use m13::ClientMessage as C;
        let mut dropped = DroppedMessages::default();
        for (message, name) in [
            (
                C::CompanionCommand {
                    seq: 1,
                    companion: 2,
                    command: m13::CompanionCommand::Stance,
                    stance: Some(m13::Stance::Unknown(255)),
                    target: None,
                    status: None,
                },
                "CompanionCommand",
            ),
            (
                C::FormChoiceClose {
                    token: 3,
                    reason: m13::FormChoiceCloseReason::Dead,
                },
                "FormChoiceClose",
            ),
            (
                C::FortuneClose {
                    token: 3,
                    reason: m13::FortuneCloseReason::Unknown(255),
                },
                "FortuneClose",
            ),
        ] {
            assert_eq!(m13_request(message, &mut dropped), None);
            assert_eq!(dropped.0.get(name), Some(&1));
        }
    }

    #[test]
    fn t_msg_65_69_74_78_m13_requests_use_the_existing_rate_buckets() {
        use cs_net::PreDecodeDecision::{Accept, Drop};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};
        use std::{sync::Arc, time::Duration};

        let clock = ManualClock::new();
        let mut limiter = MessageLimiter::with_clock(&LimitsConfig::default(), Arc::new(clock.clone()));
        let mut check = |id| limiter.check(id, p::client_message_info(id).unwrap());
        for (id, burst) in [(0x0906, 20), (0x090c, 5), (0x090e, 60)] {
            for _ in 0..burst {
                assert_eq!(check(id), Accept);
            }
            assert_eq!(check(id), Drop);
        }
        assert_eq!(check(0x0401), Drop, "Stall adverts share the chat bucket");
        let items = [0x090a, 0x0f01, 0x0f20, 0x1002, 0x1014, 0x1101, 0x0703];
        for (index, id) in items.into_iter().cycle().take(25).enumerate() {
            assert_eq!(check(id), if index < 20 { Accept } else { Drop });
        }
        clock.advance(Duration::from_secs(1));
        for (index, id) in items.into_iter().cycle().take(25).enumerate() {
            assert_eq!(check(id), if index < 10 { Accept } else { Drop });
        }
        assert_eq!(limiter.counters().dropped(p::MessageClass::Items), 20);
    }

    #[test]
    fn t_msg_12_item_move_uses_the_items_bucket_and_flood_limit() {
        use std::sync::Arc;
        use std::time::Duration;

        use cs_net::PreDecodeDecision::{Accept, Drop, ProtocolError};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};

        let clock = ManualClock::new();
        let config = LimitsConfig::default();
        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        let info = p::client_message_info(0x0703).unwrap();
        for index in 0..25 {
            let expected = if index < 20 { Accept } else { Drop };
            assert_eq!(limiter.check(info.id, info), expected);
        }
        assert_eq!(limiter.counters().dropped(p::MessageClass::Items), 5);

        // LIM-011 disconnects after 5 × (10 × rate + burst) messages in ten seconds.
        for _ in 0..5 {
            clock.advance(Duration::from_secs(1));
            for _ in 0..115 {
                assert_ne!(limiter.check(info.id, info), ProtocolError);
            }
        }
        assert_eq!(limiter.check(info.id, info), ProtocolError);
    }

    #[test]
    fn t_msg_18_skill_cast_uses_the_combat_bucket() {
        use std::sync::Arc;

        use cs_net::PreDecodeDecision::{Accept, Drop};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};

        let mut dropped = DroppedMessages::default();
        let cast = world_request(
            w::ClientMessage::SkillCast {
                seq: 17,
                skill: 41,
                target: Some(7),
                point: Some([1.0, 2.0, 3.0]),
                power: Some(100),
                status: Some(12),
                familiar: Some(false),
            },
            &mut dropped,
        )
        .unwrap();
        assert_eq!(
            cast,
            p::ClientMessage::SkillCast(p::SkillCast {
                seq: 17,
                skill: 41,
                target: Some(7),
                point: Some([1.0, 2.0, 3.0]),
                power: Some(100),
                status: Some(12),
                familiar: Some(false),
            })
        );
        assert!(dropped.0.is_empty());
        let mut limiter = MessageLimiter::with_clock(&LimitsConfig::default(), Arc::new(ManualClock::new()));
        let info = p::client_message_info(cast.id()).unwrap();
        for _ in 0..20 {
            assert_eq!(limiter.check(info.id, info), Accept);
        }
        assert_eq!(limiter.check(info.id, info), Drop);
        assert_eq!(limiter.counters().dropped(p::MessageClass::Combat), 1);
        let spend = p::client_message_info(0x0805).unwrap();
        assert_eq!(limiter.check(spend.id, spend), Accept);
    }

    #[test]
    fn npc_window_close_counts_local_values_the_client_cannot_send() {
        let mut dropped = DroppedMessages::default();
        for (window, code) in [
            (w::NpcWindow::Unknown(255), None),
            (w::NpcWindow::Menu, Some(w::ItemCode::Unknown(255))),
        ] {
            assert_eq!(
                world_request(
                    w::ClientMessage::NpcWindowClose {
                        npc: 7,
                        window,
                        code,
                        detail: None
                    },
                    &mut dropped,
                ),
                None,
            );
        }
        assert_eq!(dropped.0.get("NpcWindowClose"), Some(&2));
        assert_eq!(
            world_request(
                w::ClientMessage::NpcWindowClose {
                    npc: 7,
                    window: w::NpcWindow::Menu,
                    code: None,
                    detail: None,
                },
                &mut dropped,
            ),
            Some(p::ClientMessage::NpcWindowClose(p::NpcWindowClose {
                npc: 7,
                window: p::NpcWindow::Menu,
                code: None,
                detail: None,
            })),
        );
    }

    #[test]
    fn t_msg_51_61_m10_uses_the_shared_social_and_other_buckets() {
        use std::sync::Arc;
        use std::time::Duration;

        use cs_net::PreDecodeDecision::{Accept, Drop, ProtocolError};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};

        let clock = ManualClock::new();
        let config = LimitsConfig::default();
        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        let board = p::client_message_info(0x0A50).unwrap();
        let party = p::client_message_info(0x0A30).unwrap();
        let recommend = p::client_message_info(0x0E03).unwrap();
        let town = p::client_message_info(0x0E01).unwrap();
        let clan = p::client_message_info(0x0B01).unwrap();
        for index in 0..25 {
            assert_eq!(
                limiter.check(board.id, board),
                if index < 10 { Accept } else { Drop }
            );
        }
        assert_eq!(limiter.check(party.id, party), Drop);
        assert_eq!(limiter.check(clan.id, clan), Drop);
        assert_eq!(limiter.check(recommend.id, recommend), Drop);
        for index in 0..70 {
            assert_eq!(
                limiter.check(town.id, town),
                if index < 60 { Accept } else { Drop }
            );
        }
        assert_eq!(limiter.counters().dropped(p::MessageClass::Other), 10);

        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        for index in 0..12 {
            assert_eq!(
                limiter.check(recommend.id, recommend),
                if index < 10 { Accept } else { Drop }
            );
        }
        assert_eq!(limiter.counters().dropped(p::MessageClass::Social), 2);
        clock.advance(Duration::from_secs(1));
        for info in [board, party, clan, party, recommend] {
            assert_eq!(limiter.check(info.id, info), Accept);
        }
        assert_eq!(limiter.check(board.id, board), Drop);

        // LIM-011's ten-second flood threshold is 5 × (5 × 10 + 10) for social.
        for _ in 0..282 {
            assert_eq!(limiter.check(board.id, board), Drop);
        }
        assert_eq!(limiter.check(board.id, board), ProtocolError);
    }

    #[test]
    fn t_msg_31_war_and_chat_requests_use_separate_buckets() {
        use std::sync::Arc;
        use std::time::Duration;

        use cs_net::PreDecodeDecision::{Accept, Drop};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};

        let clock = ManualClock::new();
        let mut limiter = MessageLimiter::with_clock(&LimitsConfig::default(), Arc::new(clock.clone()));
        let treasury = p::client_message_info(0x0d57).unwrap();
        let lobby_chat = p::client_message_info(0x0d3c).unwrap();
        let report = p::client_message_info(0x0d40).unwrap();
        let question = p::client_message_info(0x0d47).unwrap();
        for index in 0..15 {
            assert_eq!(
                limiter.check(treasury.id, treasury),
                if index < 10 { Accept } else { Drop }
            );
        }
        for info in [lobby_chat, report, question, lobby_chat, report] {
            assert_eq!(limiter.check(info.id, info), Accept);
        }
        assert_eq!(limiter.check(lobby_chat.id, lobby_chat), Drop);
        assert_eq!(limiter.counters().dropped(p::MessageClass::War), 5);
        assert_eq!(limiter.counters().dropped(p::MessageClass::Chat), 1);

        clock.advance(Duration::from_secs(1));
        for _ in 0..5 {
            assert_eq!(limiter.check(treasury.id, treasury), Accept);
        }
        assert_eq!(limiter.check(treasury.id, treasury), Drop);
    }

    #[test]
    fn t_msg_42_friend_add_symbol_upload_and_room_say_use_their_wire_buckets() {
        use std::sync::Arc;
        use std::time::Duration;

        use cs_net::PreDecodeDecision::{Accept, Drop, ProtocolError};
        use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter};

        let clock = ManualClock::new();
        let config = LimitsConfig::default();
        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        let friend = p::client_message_info(0x0c12).unwrap();
        let symbol = p::client_message_info(0x0b42).unwrap();
        let room = p::client_message_info(0x0c33).unwrap();
        let chat = p::client_message_info(0x0401).unwrap();
        for index in 0..15 {
            assert_eq!(
                limiter.check(friend.id, friend),
                if index < 10 { Accept } else { Drop }
            );
        }
        assert_eq!(limiter.counters().dropped(p::MessageClass::Social), 5);
        // Q-2175: an upload costs 5 of the burst of 10, so two uploads take the whole refilled bucket.
        assert_eq!(limiter.cost(symbol.id), 5);
        clock.advance(Duration::from_secs(2));
        assert_eq!(limiter.check(symbol.id, symbol), Accept);
        assert_eq!(limiter.check(symbol.id, symbol), Accept);
        assert_eq!(limiter.check(friend.id, friend), Drop);
        assert_eq!(limiter.check(room.id, room), Accept);
        assert_eq!(limiter.check(chat.id, chat), Accept);
        for _ in 0..3 {
            assert_eq!(limiter.check(room.id, room), Accept);
        }
        assert_eq!(limiter.check(room.id, room), Drop);
        assert_eq!(limiter.counters().dropped(p::MessageClass::Chat), 1);
        // The second upload is one more social message in the flood window, so the flood comes one drop sooner.
        for _ in 0..282 {
            assert_eq!(limiter.check(friend.id, friend), Drop);
        }
        assert_eq!(limiter.check(friend.id, friend), ProtocolError);
    }

    #[test]
    fn q_1539_self_stats_preserves_the_optional_attack_interval() -> Result<(), &'static str> {
        // INP-064 (Q-1753): the optional attack_reach passes through the same way.
        for (expected, reach) in [(None, None), (Some(0.1), Some(2.5)), (Some(600.0), Some(100.0))] {
            let event = received(
                f::SessionRole::World,
                p::ServerMessage::SelfStats(p::SelfStats {
                    hp: 100,
                    hp_max: 100,
                    mp: 50,
                    mp_max: 50,
                    stats: vec![],
                    experience: 0,
                    hp_source: None,
                    attack_interval: expected,
                    attack_reach: reach,
                    attack_centre_limit: None,
                }),
            )?;
            assert!(matches!(
                event,
                Some(SessionEvent::WorldMessage(w::ServerMessage::SelfStats { attack_interval, attack_reach, .. }))
                    if attack_interval == expected && attack_reach == reach
            ));
        }
        Ok(())
    }

    /// INP-064, WLD-080 (Q-1780): the optional `attack_centre_limit` passes through present, absent and 0 (off).
    #[test]
    fn inp_064_q_1780_self_stats_maps_the_attack_centre_limit() -> Result<(), &'static str> {
        for limit in [Some(15.0), None, Some(0.0)] {
            let event = received(
                f::SessionRole::World,
                p::ServerMessage::SelfStats(p::SelfStats {
                    hp: 100,
                    hp_max: 100,
                    mp: 50,
                    mp_max: 50,
                    stats: vec![],
                    experience: 0,
                    hp_source: None,
                    attack_interval: None,
                    attack_reach: Some(2.0),
                    attack_centre_limit: limit,
                }),
            )?;
            assert!(
                matches!(
                    event,
                    Some(SessionEvent::WorldMessage(w::ServerMessage::SelfStats {
                        attack_reach: Some(2.0),
                        attack_centre_limit,
                        ..
                    })) if attack_centre_limit == limit
                ),
                "{limit:?}"
            );
        }
        Ok(())
    }

    // ISV-083 / MSG-001 (Q-1615): the named seed maps to the world event, and the message is
    // accepted in every state the client can receive it in.
    #[test]
    fn isv_083_service_effect_maps_to_a_world_event_in_its_three_states() -> Result<(), &'static str> {
        let seed = include_bytes!("../../../cs-proto/fuzz/corpus/message_decode/items_0753_service_effect");
        let wire = p::ServerMessage::decode(0x0753, &seed[4..], 0).map_err(|_| "decode")?;
        assert_eq!(
            received(f::SessionRole::World, wire)?,
            Some(SessionEvent::WorldMessage(w::ServerMessage::ServiceEffect {
                npc: 7,
                effect: 4242,
            }))
        );
        let info = p::server_message_info(0x0753).ok_or("info")?;
        let mut states = info.states.to_vec();
        states.sort_by_key(|state| format!("{state:?}"));
        assert_eq!(
            states,
            [
                p::SessionState::Entering,
                p::SessionState::InWorld,
                p::SessionState::ZoneLoading
            ]
        );
        Ok(())
    }

    // FXR-098 / MSG-001 (Q-1718): `EventEffect` maps to the world event with its entity and event name, and the
    // message is accepted in every state the client can receive it in.
    #[test]
    fn fxr_098_q_1718_event_effect_maps_to_a_world_event_in_its_three_states() -> Result<(), &'static str> {
        let wire = p::ServerMessage::EventEffect(p::EventEffect {
            id: 7,
            event: "parade".to_owned(),
        });
        assert_eq!(
            received(f::SessionRole::World, wire)?,
            Some(SessionEvent::WorldMessage(w::ServerMessage::EventEffect {
                id: 7,
                event: "parade".to_owned(),
            }))
        );
        let info = p::server_message_info(0x0312).ok_or("info")?;
        let mut states = info.states.to_vec();
        states.sort_by_key(|state| format!("{state:?}"));
        assert_eq!(
            states,
            [
                p::SessionState::Entering,
                p::SessionState::InWorld,
                p::SessionState::ZoneLoading
            ]
        );
        Ok(())
    }

    // T-MSG-07 (adapter): preserve the strike payload and its optional kind.
    #[test]
    fn attack_result_preserves_strike_fields() -> Result<(), &'static str> {
        let result = p::AttackResult {
            attacker: 17,
            target: 23,
            result: p::AttackOutcome::Critical,
            damage: 12,
            target_hp_pct: 88,
            kind: None,
        };
        for (wire_kind, local_kind) in [
            (None, None),
            (Some(p::AttackKind::Strike), Some(w::AttackKind::Strike)),
            (Some(p::AttackKind::Ranged), Some(w::AttackKind::Ranged)),
            (Some(p::AttackKind::Special), Some(w::AttackKind::Special)),
        ] {
            assert_eq!(
                received(
                    f::SessionRole::World,
                    p::ServerMessage::AttackResult(p::AttackResult {
                        kind: wire_kind,
                        ..result.clone()
                    })
                )?,
                Some(SessionEvent::WorldMessage(w::ServerMessage::AttackResult {
                    attacker: 17,
                    target: 23,
                    result: w::AttackOutcome::Critical,
                    damage: 12,
                    target_hp_pct: 88,
                    kind: local_kind,
                }))
            );
        }
        assert_eq!(
            received(
                f::SessionRole::World,
                p::ServerMessage::AttackResult(p::AttackResult {
                    target_hp_pct: 101,
                    ..result
                })
            ),
            Err("AttackResult.target_hp_pct")
        );
        Ok(())
    }

    /// MSG-001: every server message of the schema, as the protocol's fuzz corpus holds it, reaches the client as
    /// the local event of the same name: a login-side message for the role it arrived on, a world event otherwise.
    /// Only `Ping` and `Pong` stay in the session layer, and only the fixed-length fields the fuzzer shortens are
    /// refused.
    #[test]
    fn msg_001_every_corpus_server_message_maps_to_the_local_event_of_its_name() {
        let corpus =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-proto/fuzz/corpus/message_decode");
        let schema: std::collections::BTreeSet<_> = (0..=u16::MAX)
            .filter_map(p::server_message_info)
            .map(|info| info.name)
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut refused = std::collections::BTreeSet::new();
        for file in std::fs::read_dir(corpus).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            let [lo, hi, minor_lo, minor_hi, body @ ..] = bytes.as_slice() else {
                continue;
            };
            let Some(info) = p::server_message_info(u16::from_le_bytes([*lo, *hi])) else {
                continue;
            };
            let minor = u16::from_le_bytes([*minor_lo, *minor_hi]);
            let Ok(wire) = p::ServerMessage::decode(info.id, body, minor) else {
                continue;
            };
            for role in [f::SessionRole::Login, f::SessionRole::World] {
                let text = match received(role, wire.clone()) {
                    Ok(Some(event)) => format!("{event:?}"),
                    Ok(None) => {
                        assert!(matches!(info.name, "Ping" | "Pong"), "{} was dropped", info.name);
                        seen.insert(info.name);
                        continue;
                    }
                    Err(field) => {
                        refused.insert((info.name, field));
                        continue;
                    }
                };
                let front = format!("Message {{ role: {role:?}, message: ");
                let local = text
                    .strip_prefix("WorldMessage(")
                    .or_else(|| text.strip_prefix(front.as_str()))
                    .unwrap_or_else(|| panic!("{} maps to {text}", info.name));
                let rest = local
                    .strip_prefix(info.name)
                    .unwrap_or_else(|| panic!("{} maps to {local}", info.name));
                assert!(
                    !rest.starts_with(char::is_alphanumeric),
                    "{} maps to {local}",
                    info.name
                );
                seen.insert(info.name);
            }
        }
        // The corpus only holds shortened hashes and tickets; full-length ones map field by field.
        let login = f::SessionRole::Login;
        let hello = p::HelloOk {
            protocol: p::ProtocolVersion { major: 1, minor: 2 },
            realm_name: "Realm".into(),
            content_release: 9,
            release_hash: vec![7; 32],
            motd: Some("realm.motd".into()),
            extensions: Vec::new(),
            registration: true,
        };
        assert_eq!(
            received(login, p::ServerMessage::HelloOk(hello)),
            Ok(Some(SessionEvent::Message {
                role: login,
                message: f::ServerMessage::HelloOk {
                    protocol: [1, 2],
                    realm_name: "Realm".into(),
                    content_release: 9,
                    release_hash: [7; 32],
                    motd: Some(StringId("realm.motd".into())),
                    registration: true,
                },
            }))
        );
        let ticket = p::WorldTicket {
            ticket: (0..32).collect(),
            host: "world.invalid".into(),
            port: 15_100,
            expires_in: 30,
        };
        assert_eq!(
            received(login, p::ServerMessage::WorldTicket(ticket)),
            Ok(Some(SessionEvent::Message {
                role: login,
                message: f::ServerMessage::WorldTicket {
                    ticket: f::Ticket(std::array::from_fn(|index| index as u8)),
                    host: "world.invalid".into(),
                    port: 15_100,
                    expires_in: 30,
                },
            }))
        );
        seen.extend(["HelloOk", "WorldTicket"]);
        assert_eq!(seen, schema, "the corpus holds every server message");
        assert_eq!(
            refused,
            [("HelloOk", "release_hash"), ("WorldTicket", "ticket")].into(),
        );
    }

    /// MSG-001: each local request reaches the wire as the message of the same name, with every field carried
    /// over under its schema name and value.
    #[test]
    fn msg_001_client_requests_map_to_the_wire_message_of_the_same_name_and_fields() {
        #[derive(serde::Deserialize)]
        struct Row<T> {
            m: T,
        }
        fn parse<T: serde::de::DeserializeOwned>(row: &str) -> T {
            toml::from_str::<Row<T>>(&format!("m = {{ {row} }}"))
                .unwrap_or_else(|error| panic!("{row}: {error}"))
                .m
        }
        let mut differences = Vec::new();
        let mut same = |local: &dyn std::fmt::Debug, wire: Option<p::ClientMessage>| {
            let local = format!("{local:?}");
            let text = format!("{wire:?}");
            let fields = wire.and_then(|wire| {
                let name = p::client_message_info(wire.id())?.name;
                text.strip_prefix(&format!("Some({name}("))?
                    .strip_suffix("))")
                    .map(str::to_owned)
            });
            if fields.as_deref() != Some(local.as_str()) {
                differences.push(format!("{local}\n  became {text}"));
            }
        };

        let mut dropped = DroppedMessages::default();
        let mut world: Vec<w::ClientMessage> = [
            "type = 'interact', target = 7",
            "type = 'chat_send', channel = 'whisper', to = 'Friend', text = 'hello'",
            "type = 'item_move', seq = 3, from = { area = 1, index = 2 }, to = { area = 4, index = 5 }, serial = 66, count = 7",
            "type = 'item_destroy', seq = 3, at = { area = 1, index = 2 }, serial = 66, count = 7",
            "type = 'item_use', seq = 3, at = { area = 1, index = 2 }, serial = 66, target = 8, point = [1.5, 2.5, 3.5], status = 9",
            "type = 'item_drop', seq = 3, at = { area = 1, index = 2 }, serial = 66, count = 7",
            "type = 'money_move', seq = 3, from = 'carried', to = 'storage', amount = 900",
            "type = 'inventory_request'",
            "type = 'seal_info_request', seq = 3, serial = 66",
            "type = 'loot_open', bundle = 12",
            "type = 'loot_take', seq = 3, bundle = 12, index = 4",
            "type = 'npc_menu_choice', npc = 13, menu = 14, choice = 2",
            "type = 'mall_request', seq = 5",
            "type = 'stat_reset', npc = 13, query = true, price = 900",
            "type = 'shop_buy', seq = 3, npc = 13, shop = 20, item = 21, count = 7, to = { area = 1, index = 2 }, price = 900, page = 1, place = 6",
            "type = 'shop_sell', seq = 3, npc = 13, at = { area = 1, index = 2 }, serial = 66, count = 7, price = 900",
            "type = 'repair', seq = 3, npc = 13, at = { area = 1, index = 2 }, serial = 66, price = 900",
            "type = 'trade_ask', target = 14",
            "type = 'trade_answer', accept = true",
            "type = 'trade_offer', seq = 3, at = { area = 1, index = 2 }, serial = 66, count = 7",
            "type = 'trade_decide'",
            "type = 'trade_cancel'",
            "type = 'skill_cancel'",
            "type = 'projectile_hit', cast = 23, target = 8, point = [1.5, 2.5, 3.5], projectile = 2",
            "type = 'status_cancel', instance = 15",
            "type = 'skill_point_spend', page = 2, points = 3",
            "type = 'skill_reset', npc = 13, query = false, price = 900",
            "type = 'class_change_query', npc = 16",
            "type = 'class_change', npc = 17, class = 106",
            "type = 'spend_stat_point', seq = 3, stat = 2, points = 4",
        ]
        .map(parse)
        .into();
        // Requests the developer fixtures cannot hold.
        world.extend([
            w::ClientMessage::MoveInput {
                seq: 3,
                tick: 40,
                position: [1.5, 2.5, 3.5],
                heading: 0.25,
                mode: w::MoveMode::Back,
                speed: Some(4.5),
            },
            w::ClientMessage::Emote { action: 12 },
            w::ClientMessage::Posture { sitting: true },
            w::ClientMessage::WhisperBlock { blocked: true },
            w::ClientMessage::AttackStart { target: 8 },
            w::ClientMessage::AttackStop,
            w::ClientMessage::ObjectUse { event_id: 9 },
            w::ClientMessage::RespawnRequest,
            w::ClientMessage::TargetHpRequest { target: 10 },
            w::ClientMessage::GmCommand {
                line: "/notice hello".into(),
            },
        ]);
        for window in [
            "shop",
            "repair",
            "storage",
            "service",
            "quests",
            "stat_reset",
            "warp",
            "war",
            "sale_board",
        ] {
            world.push(parse(&format!(
                "type = 'npc_window_close', npc = 7, window = '{window}'"
            )));
        }
        for message in world {
            same(&message, world_request(message.clone(), &mut dropped));
        }

        for row in [
            "type = 'npc_answer', token = 30, choice = 2, pick = 1",
            "type = 'npc_prompt_answer', token = 30, number = -4, text = 'yes'",
            "type = 'npc_dialog_close', token = 30, reason = 'too_far'",
            "type = 'npc_quest_choose', npc = 13, quest = 31",
            "type = 'warp_choose', token = 30, id = 32",
            "type = 'quest_request', seq = 3, action = 'abandon', quest = 31, npc = 13, pick = 1",
            "type = 'party_invite', name = 'Friend'",
            "type = 'party_answer', from = 70, accept = true, blocked = false",
            "type = 'party_leave'",
            "type = 'party_kick', member = 70",
            "type = 'party_disband'",
            "type = 'party_promote', member = 71",
            "type = 'party_loot', mode = 'round_robin'",
            "type = 'board_query', page = 2, kind = 'seekers', zone = 21, level_band = 3",
            "type = 'board_register', kind = 'party', wanted = 5, message = 'join'",
            "type = 'board_remove'",
            "type = 'board_join_ask', leader = 'Leader'",
            "type = 'board_join_answer', seeker = 72, accept = true",
            "type = 'town_return', seq = 3",
            "type = 'recommend', target = 14",
            "type = 'war_info_request', war = 33",
            "type = 'event_join', war = 33, join = true",
        ] {
            let message: m10::ClientMessage = parse(row);
            same(&message, Some(m10_request(message.clone())));
        }

        for row in [
            "type = 'clan_invite', target = 14",
            "type = 'alliance_invite', target = 14",
            "type = 'symbol_request', clans = [40, 41]",
            "type = 'clan_war_declare', kind = 'battle', target = 14, name = 'Rivals'",
            "type = 'clan_war_answer', challenge = 42, accept = true",
            "type = 'clan_war_withdraw'",
            "type = 'clan_war_surrender'",
            "type = 'clan_transfer_candidates_request'",
            "type = 'block_remove', name = 'Friend'",
            "type = 'room_kick', name = 'Friend'",
        ] {
            let message: m11::ClientMessage = parse(row);
            same(&message, Some(m11_request(message.clone())));
        }

        for row in [
            "type = 'duel_challenge', target = 'Rival'",
            "type = 'duel_answer', accept = true",
            "type = 'arena_list_request', npc = 13, page = 2",
            "type = 'lobby_action', action = 'stake_down'",
            "type = 'lobby_chat', text = 'ready'",
            "type = 'lobby_bet', slot = 2, op = 'remove', at = { area = 1, index = 2 }, serial = 66, count = 7",
            "type = 'report', name = 'Rival', charge = 'spam'",
            "type = 'report_list_request', page = 2",
            "type = 'report_vote', report = 51, vote = 'object'",
            "type = 'question', op = 'detain', name = 'Rival', text = 'why', count = 3",
            "type = 'election_request', npc = 13, op = 'post_plan', name = 'Ruler', text = 'plan'",
            "type = 'impeach_request', npc = 13, op = 'public_vote', in_favour = false",
            "type = 'ruler_command', command = 'weather', rate = 4, name = 'Ruler', amount = 900, weather = 2, text = 'rain'",
            "type = 'treasury_request', npc = 13, op = 'set_rate', rate = 4, text = 'tax'",
            "type = 'map_vote_request', npc = 13, op = 'vote', zone = 21",
            "type = 'siege_request', npc = 13, castle = 1, op = 'set_fee', town = 2, rate = 4, fee = 900",
            "type = 'cloak_buy', npc = 13, cloak = 52, colour = 53",
        ] {
            let message: war::ClientMessage = parse(row);
            same(&message, Some(war_request(message.clone())));
        }

        let mut m13_rows: Vec<String> = [
            "type = 'familiar_feed', seq = 3, at = { area = 1, index = 2 }, serial = 66",
            "type = 'familiar_speak', message = 60",
            "type = 'familiar_loot_filter', stackable = true, min_value = 900, enabled = false",
            "type = 'stall_open', seq = 3",
            "type = 'stall_add', seq = 3, place = 6, at = { area = 1, index = 2 }, serial = 66, count = 7, price = 900",
            "type = 'stall_remove', seq = 3, place = 6",
            "type = 'stall_start', seq = 3, title = 'Wares'",
            "type = 'stall_close'",
            "type = 'stall_browse', seq = 3, owner = 14",
            "type = 'stall_buy', seq = 3, owner = 14, place = 6, serial = 66, count = 7, price = 900, to = { area = 1, index = 2 }",
            "type = 'stall_leave'",
            "type = 'mall_buy', seq = 3, offer = 61, price = 900",
            "type = 'mall_close'",
            "type = 'form_choose', seq = 3, token = 30, row = 62",
            "type = 'fortune_draw', seq = 3, token = 30, pick = 2",
            "type = 'fortune_accept', seq = 3, token = 30",
            "type = 'seal_list', seq = 3, mode = 'unseal', at = { area = 1, index = 2 }, serial = 66",
            "type = 'unseal_character', seq = 3, at = { area = 1, index = 2 }, serial = 66, slot = 1",
            "type = 'sale_board_query', seq = 3, kind = 'sell', page = 2, open = true",
            "type = 'sale_board_register', seq = 3, kind = 'buy', title = 'Wanted', memo = 'memo', price = 900",
            "type = 'sale_board_remove', seq = 3, kind = 'sell', post = 63",
            "type = 'sale_board_trade', seq = 3, kind = 'buy', post = 63, fee = 900",
        ]
        .map(String::from)
        .into();
        for stance in [
            "assist",
            "protect",
            "loot",
            "hide",
            "guard",
            "hold",
            "watch",
            "formation",
            "rest",
        ] {
            m13_rows.push(format!(
                "type = 'companion_command', seq = 3, companion = 14, command = 'stance', stance = '{stance}', target = 8, status = 9"
            ));
        }
        for row in &m13_rows {
            let message: m13::ClientMessage = parse(row);
            same(&message, m13_request(message.clone(), &mut dropped));
        }

        for message in [
            f::ClientMessage::SelectCharacter { id: 70 },
            f::ClientMessage::ZoneReady { zone: 21 },
            f::ClientMessage::ReturnToCharacterSelect,
        ] {
            same(&message, front_request(message.clone(), &mut dropped));
        }
        assert_eq!(differences, Vec::<String>::new());
        assert!(dropped.0.is_empty(), "{dropped:?}");
        // Secrets are kept out of `Debug`, so these are compared by value.
        let pos = p::Pos { area: 1, index: 2 };
        let service: w::ClientMessage = parse(
            "type = 'service_request', seq = 3, npc = 13, service = 22, action = 'preview', inputs = [{ role = 1, pos = { area = 1, index = 2 }, serial = 66, count = 7 }], text = 'note'",
        );
        assert_eq!(
            world_request(service, &mut dropped),
            Some(p::ClientMessage::ServiceRequest(p::ServiceRequest {
                seq: 3,
                npc: 13,
                service: 22,
                action: p::ServiceAction::Preview,
                inputs: vec![p::ServiceInput {
                    role: 1,
                    pos: pos.clone(),
                    serial: 66,
                    count: 7,
                }],
                text: Some("note".into()),
            }))
        );
        let create: war::ClientMessage =
            parse("type = 'arena_create', npc = 13, kind = 'single', name = 'Ring', password = 'pw'");
        assert_eq!(
            war_request(create),
            p::ClientMessage::ArenaCreate(p::ArenaCreate {
                npc: 13,
                kind: p::ArenaKind::Single,
                name: "Ring".into(),
                password: Some("pw".into()),
            })
        );
        let join: war::ClientMessage =
            parse("type = 'arena_join', npc = 13, room = 50, spectate = true, password = 'pw'");
        assert_eq!(
            war_request(join),
            p::ClientMessage::ArenaJoin(p::ArenaJoin {
                npc: 13,
                room: 50,
                spectate: true,
                password: Some("pw".into()),
            })
        );
        let seal: m13::ClientMessage = parse(
            "type = 'seal_character', seq = 3, at = { area = 1, index = 2 }, serial = 66, character = 70, name = 'Hero', code = 'abc'",
        );
        assert_eq!(
            m13_request(seal, &mut dropped),
            Some(p::ClientMessage::SealCharacter(p::SealCharacter {
                seq: 3,
                at: pos,
                serial: 66,
                character: 70,
                name: "Hero".into(),
                code: "abc".into(),
            }))
        );
        assert_eq!(
            front_request(
                f::ClientMessage::CreateAccount {
                    account: f::Credential("account".into()),
                    password: f::Credential("secret".into()),
                },
                &mut dropped,
            ),
            Some(p::ClientMessage::CreateAccount(p::CreateAccount {
                account: "account".into(),
                password: "secret".into(),
            }))
        );
        let rename = f::ClientMessage::RenameCharacter {
            id: 70,
            name: "Hero".into(),
        };
        assert_eq!(front_request(rename, &mut dropped), None);
        assert_eq!(dropped.0.get("RenameCharacter"), Some(&1));
    }

    /// The wire values of one code list, as the protocol decodes them: every byte that decodes in the code's place
    /// of a reply carrying it. `pair` holds two of its values, which find that place.
    fn wire_values<T: Copy + std::fmt::Debug>(
        carrier: impl Fn(T) -> p::ServerMessage,
        field: impl Fn(p::ServerMessage) -> Option<T>,
        pair: [T; 2],
    ) -> Vec<T> {
        let minor = p::PROTOCOL_VERSION.minor;
        let id = carrier(pair[0]).id();
        let [a, b] = pair.map(|code| carrier(code).encode(minor).unwrap());
        assert_eq!(a.len(), b.len(), "{pair:?}");
        let places: Vec<_> = (0..a.len()).filter(|&at| a[at] != b[at]).collect();
        let [at] = *places.as_slice() else {
            panic!("{pair:?} differ in {places:?}");
        };
        (0..=u8::MAX)
            .filter_map(|value| {
                let mut body = a.clone();
                body[at] = value;
                p::ServerMessage::decode(id, &body, minor).ok().and_then(&field)
            })
            .collect()
    }

    /// Each wire value with the client value it arrives as, both by name.
    fn arrivals<W: Copy + std::fmt::Debug, L: From<W> + std::fmt::Debug>(
        values: &[W],
    ) -> Vec<(String, String)> {
        values
            .iter()
            .map(|&value| (format!("{value:?}"), format!("{:?}", L::from(value))))
            .collect()
    }

    /// Q-2492 (NQP-064, NQP-012): every value of each wire code list arrives as the client value of the same name,
    /// so each shows its own text. The values come from the protocol's decoder, not from a typed list, so a code the
    /// schema gains is checked too. Every other list in this file maps by name without a collapse.
    #[test]
    fn q_2492_every_wire_code_arrives_as_the_client_code_of_its_name() {
        macro_rules! codes {
            ($name:literal, $local:ty, $pair:expr, $message:ident { $field:ident $(, $rest:ident: $value:expr)* $(,)? }) => {
                (
                    $name,
                    arrivals::<_, $local>(&wire_values(
                        |code| p::ServerMessage::$message(p::$message { $field: code $(, $rest: $value)* }),
                        |message| match message {
                            p::ServerMessage::$message(message) => Some(message.$field),
                            _ => None,
                        },
                        $pair,
                    )),
                )
            };
        }
        // Collapses the spec intends, as (list, wire value, client value) with the spec line that allows each. There
        // are none: every party refusal has its own text (NQP-064, Q-2492), and an object result's rows match the
        // service `switch` (NQP-012; WAR-052 refuses a switch with it).
        const COLLAPSES: [(&str, &str, &str); 0] = [];

        use p::{ClassChangeOfferCode as Offer, ObjectService as Service};
        let lists = [
            codes!(
                "SocialCode",
                social::SocialCode,
                [p::SocialCode::Ok, p::SocialCode::NotFound],
                SymbolAllowed {
                    code,
                    version: 1,
                    cost: 2
                }
            ),
            codes!(
                "ItemCode",
                w::ItemCode,
                [p::ItemCode::Ok, p::ItemCode::Stale],
                MallClosed { code, detail: None }
            ),
            codes!(
                "SkillCode",
                w::SkillCode,
                [p::SkillCode::Unknown, p::SkillCode::NotKnown],
                SkillFailed {
                    code,
                    seq: None,
                    cast: None,
                    skill: 1,
                    detail: None,
                    caster: None
                }
            ),
            codes!(
                "SkillResetCode",
                w::SkillResetCode,
                [p::SkillResetCode::Ok, p::SkillResetCode::Money],
                SkillResetResult {
                    code,
                    query: false,
                    price: 0,
                    free: 0
                }
            ),
            codes!(
                "ClassChangeOfferCode",
                w::ClassChangeOfferCode,
                [Offer::Offer, Offer::TooLow],
                ClassChangeOffer {
                    code,
                    npc: 1,
                    classes: Vec::new()
                }
            ),
            codes!(
                "ClassChangeResultCode",
                w::ClassChangeResultCode,
                [p::ClassChangeResultCode::Ok, p::ClassChangeResultCode::Money],
                ClassChangeResult { code, class: 0 }
            ),
            codes!(
                "StatResetCode",
                npc::StatResetCode,
                [p::StatResetCode::Ok, p::StatResetCode::NotEnoughMoney],
                StatResetResult {
                    code,
                    query: false,
                    price: 0,
                    free_points: 0,
                    detail: None
                }
            ),
            codes!(
                "WarpCode",
                npc::WarpCode,
                [p::WarpCode::Ok, p::WarpCode::Level],
                WarpResult {
                    code,
                    id: 1,
                    name: None,
                    args: Vec::new(),
                    detail: None
                }
            ),
            codes!(
                "ObjectService",
                npc::ObjectService,
                [Service::Bind, Service::Warp],
                ObjectResult {
                    service,
                    event_id: 1,
                    code: p::ObjectCode::Ok
                }
            ),
            codes!(
                "ObjectCode",
                npc::ObjectCode,
                [p::ObjectCode::Ok, p::ObjectCode::Failed],
                ObjectResult {
                    code,
                    event_id: 1,
                    service: Service::Bind
                }
            ),
            codes!(
                "QuestCode",
                npc::QuestCode,
                [p::QuestCode::Ok, p::QuestCode::NotAllowed],
                QuestResult {
                    code,
                    seq: None,
                    quest: 1,
                    detail: None
                }
            ),
            codes!(
                "PartyCode",
                npc::PartyCode,
                [p::PartyCode::Ok, p::PartyCode::Declined],
                PartyResult { code, detail: None }
            ),
            codes!(
                "TownCode",
                helper::TownCode,
                [p::TownCode::Ok, p::TownCode::Dead],
                TownResult { code, seq: 1 }
            ),
            codes!(
                "WkcCode",
                scenes::WkcCode,
                [p::WkcCode::Ok, p::WkcCode::NotAllowed],
                ReportResult { code }
            ),
            codes!(
                "CompanionCode",
                m13::CompanionCode,
                [p::CompanionCode::Ok, p::CompanionCode::None],
                CompanionCommandResult {
                    code,
                    seq: 1,
                    companion: None,
                    command: p::CompanionCommandKind::Stance,
                    stance: None,
                    detail: None
                }
            ),
        ];

        let schema =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-proto/protocol/messages.toml");
        let schema: toml::Value = toml::from_str(&std::fs::read_to_string(schema).unwrap()).unwrap();
        let schema_values = |name: &str| {
            schema
                .get("enums")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .find(|definition| definition.get("name").and_then(toml::Value::as_str) == Some(name))
                .and_then(|definition| definition.get("values"))
                .and_then(toml::Value::as_array)
                .map(Vec::len)
        };
        let mut swallowed = Vec::new();
        for (name, arrivals) in &lists {
            assert_eq!(
                Some(arrivals.len()),
                schema_values(name),
                "{name}: every value decodes"
            );
            for (wire, local) in arrivals {
                if wire != local && !COLLAPSES.contains(&(*name, wire.as_str(), local.as_str())) {
                    swallowed.push(format!("{name}::{wire} arrives as {local}"));
                }
            }
        }
        assert_eq!(swallowed, Vec::<String>::new());

        // Every other list maps by name: its match is exhaustive, so a code the schema gains must be named there,
        // and a collapse (`; Wire => Client`) would only be allowed here.
        let checked: Vec<_> = lists.iter().map(|(name, _)| *name).collect();
        let mut unchecked = Vec::new();
        for line in include_str!("mapping.rs").lines() {
            let Some(rest) = line.strip_prefix("enum_from!(p::") else {
                continue;
            };
            let (name, rest) = rest.split_once(' ').unwrap();
            let values = rest.split_once('{').unwrap().1.split_once('}').unwrap().0;
            if !checked.contains(&name) && (name.ends_with("Code") || values.contains(';')) {
                unchecked.push(name);
            }
        }
        assert_eq!(
            unchecked,
            Vec::<&str>::new(),
            "code lists or collapses this test does not decode"
        );
    }
}
