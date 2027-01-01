//! In-memory messages from the specs/32 catalogue (MSG-001, MSG-010).
//!
//! The transport adapter owns wire encoding and validation of protocol bounds.

use cs_formats::strings::StringId;
use serde::Deserialize;

use super::{
    helper::TownCode,
    m13::*,
    npc::*,
    scenes::{StripItem, StripOp, UtcTime, WarId, WkcCode},
    social::*,
    war::{
        ArenaKind, ArenaOp, ArenaRoom, BetSlot, BoardSection, ClanTag, CloakOffer, DuelPhase, DuelResult,
        ElectionNominee, ElectionOp, ElectionPhase, ImpeachPhase, ImpeachReplyOp, LobbyAction, LobbyGroup,
        MapVoteReplyOp, MapVotes, NationCount, NationScore, ObjectiveOwner, QuestionOp, ReportRow,
        RoomEventPhase, RulerCommand, RulerWindow, SiegeClan, SiegeOp, SiegeRate, SiegeSchedule, SiegeWindow,
        TreasuryOp, WarPhase,
    },
};

pub use super::items::*;
pub use super::skills::*;
pub use cs_world::entities::ArrivalKind;

use crate::front::messages::{CharacterState, CharacterSummary};
pub use crate::front::messages::{EquippedItem, SocialClan, SocialRoom, SocialTag, SystemMessageStyle};

pub type EntityId = u32;

fn read_string_ids<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<StrId>, D::Error> {
    use serde::de::Error;
    Vec::<String>::deserialize(d)?
        .into_iter()
        .map(|id| id.parse::<StringId>().map_err(D::Error::custom))
        .collect()
}
pub type CharId = u64;
pub type ZoneId = u16;
pub type Tick = u32;
pub type Heading = f32;

/// Messages the world screen sends on the world session.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    #[serde(skip_deserializing)]
    MoveInput {
        seq: u16,
        tick: Tick,
        position: [f32; 3],
        heading: Heading,
        mode: MoveMode,
        speed: Option<f32>,
    },
    Interact {
        target: EntityId,
    },
    #[serde(skip_deserializing)]
    Emote {
        action: u16,
    },
    #[serde(skip_deserializing)]
    Posture {
        sitting: bool,
    },
    ChatSend {
        channel: ChatChannel,
        to: Option<String>,
        text: String,
    },
    #[serde(skip_deserializing)]
    WhisperBlock {
        blocked: bool,
    },
    #[serde(skip_deserializing)]
    Target {
        target: Option<EntityId>,
    },
    #[serde(skip_deserializing)]
    AttackStart {
        target: EntityId,
    },
    #[serde(skip_deserializing)]
    AttackStop,
    ObjectUse {
        event_id: u32,
    },
    #[serde(skip_deserializing)]
    RespawnRequest,
    #[serde(skip_deserializing)]
    TargetHpRequest {
        target: EntityId,
    },
    #[serde(skip_deserializing)]
    GmCommand {
        line: String,
    },
    ItemMove {
        seq: u16,
        from: Pos,
        to: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        count: u32,
    },
    ItemDestroy {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        count: u32,
    },
    ItemUse {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        status: Option<u32>,
    },
    ItemDrop {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        count: u32,
    },
    MoneyMove {
        seq: u16,
        from: MoneyPlace,
        to: MoneyPlace,
        #[serde(deserialize_with = "super::items::read_u64")]
        amount: u64,
    },
    InventoryRequest,
    SealInfoRequest {
        seq: u16,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
    },
    LootOpen {
        bundle: EntityId,
    },
    LootTake {
        seq: u16,
        bundle: EntityId,
        index: Option<u8>,
    },
    NpcMenuChoice {
        npc: EntityId,
        menu: u16,
        choice: u8,
    },
    MallRequest {
        seq: u16,
    },
    StatReset {
        npc: EntityId,
        query: bool,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
    },
    ShopBuy {
        seq: u16,
        npc: EntityId,
        shop: u32,
        item: u32,
        count: u32,
        to: Option<Pos>,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
        page: u8,
        place: u8,
    },
    ShopSell {
        seq: u16,
        npc: EntityId,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        count: u32,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
    },
    Repair {
        seq: u16,
        npc: EntityId,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
    },
    NpcWindowClose {
        npc: EntityId,
        window: NpcWindow,
        code: Option<ItemCode>,
        detail: Detail,
    },
    TradeAsk {
        target: EntityId,
    },
    TradeAnswer {
        accept: bool,
    },
    TradeOffer {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        count: u32,
    },
    TradeDecide,
    TradeCancel,
    ServiceRequest {
        seq: u16,
        npc: EntityId,
        service: u16,
        action: ServiceAction,
        inputs: Vec<ServiceInput>,
        text: Option<String>,
    },
    // Skills requests (0x0801–0x0808).
    SkillCast {
        seq: u16,
        skill: u32,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        power: Option<u8>,
        status: Option<u32>,
        familiar: Option<bool>,
    },
    #[serde(deserialize_with = "super::skills::read_skill_cancel")]
    SkillCancel,
    ProjectileHit {
        cast: u32,
        target: Option<EntityId>,
        point: [f32; 3],
        /// The projectile's index in the cast, 0 first (SKS-038, Q-2650).
        #[serde(default)]
        projectile: u8,
    },
    StatusCancel {
        instance: u32,
    },
    SkillPointSpend {
        page: u8,
        points: u8,
    },
    SkillReset {
        npc: EntityId,
        query: bool,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
    },
    ClassChangeQuery {
        npc: EntityId,
    },
    ClassChange {
        npc: EntityId,
        class: u16,
    },
    SpendStatPoint {
        seq: u16,
        stat: u16,
        points: u16,
    },
}

/// Messages delivered to the world screen, including its entry and loading markers.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerMessage {
    #[serde(skip_deserializing)]
    EnterWorld {
        zone: ZoneId,
        position: [f32; 3],
        heading: Heading,
        // The catalogue names this field `self`, a reserved Rust keyword.
        character: Box<CharState>,
        tick: Tick,
        tick_rate: u16,
        time_of_day: f32,
        entity: EntityId,
    },
    #[serde(skip_deserializing)]
    ZoneEntered {
        zone: ZoneId,
    },
    ZoneRules {
        zone: ZoneId,
        hostility: Option<u8>,
        trade_other_nations: bool,
        talk_other_nations: bool,
        tax_percent: u8,
        flags: u32,
    },
    #[serde(skip_deserializing)]
    MoveCorrection {
        seq: u16,
        position: [f32; 3],
        heading: Heading,
    },
    #[serde(skip_deserializing)]
    EntitySpawn {
        id: EntityId,
        kind: EntityKind,
        template: u32,
        name: String,
        position: [f32; 3],
        heading: Heading,
        nation: u8,
        level: u16,
        hp_pct: u8,
        state: u32,
        appearance: Vec<u16>,
        equipment: Vec<EquippedItem>,
        zone_object: Option<u32>,
        form: Option<u32>,
        player: Option<SpawnPlayer>,
        wear: Option<Vec<SlotWear>>,
        social: Option<SocialTag>,
        standing: Option<Standing>,
        companion: Option<SpawnCompanion>,
        reach_radius: Option<f32>,
        arrival: Option<ArrivalKind>,
        /// The entity's NPC type when its spawn assigned one other than its template's (Q-1749); npc and monster
        /// kinds only.
        npc_type: Option<u8>,
    },
    #[serde(skip_deserializing)]
    EntityDespawn {
        id: EntityId,
        reason: DespawnReason,
    },
    #[serde(skip_deserializing)]
    EntityMove {
        id: EntityId,
        tick: Tick,
        position: [f32; 3],
        heading: Heading,
        mode: MoveMode,
        speed: Option<f32>,
    },
    #[serde(skip_deserializing)]
    EntityState {
        id: EntityId,
        hp_pct: u8,
        state: u32,
    },
    EntityStanding {
        id: EntityId,
        standing: Standing,
    },
    ZoneChange {
        zone: ZoneId,
        position: [f32; 3],
        heading: Heading,
    },
    Teleport {
        position: [f32; 3],
        heading: Heading,
    },
    TimeOfDay {
        time: u32,
        year: u16,
        month: u8,
        day: u8,
        weather: u16,
        intensity: u8,
    },
    SelfStats {
        hp: u32,
        hp_max: u32,
        mp: u32,
        mp_max: u32,
        stats: Vec<StatValue>,
        #[serde(deserialize_with = "super::items::read_u64")]
        experience: u64,
        hp_source: Option<EntityId>,
        attack_interval: Option<f32>,
        /// INP-064 (Q-1753): the character's attack reach with its statuses, when it changed or after entering the world.
        attack_reach: Option<f32>,
        /// INP-064, WLD-080 (Q-1780): the character's centre limit (0 = off), on the same occasions as `attack_reach`.
        attack_centre_limit: Option<f32>,
    },
    #[serde(skip_deserializing)]
    EntityAction {
        id: EntityId,
        action: u16,
        target: Option<EntityId>,
    },
    /// FXR-098 (Q-1718): the server's `effect` event action names a profile's own event to play on the entity.
    EventEffect {
        id: EntityId,
        event: String,
    },
    #[serde(skip_deserializing)]
    LevelChange {
        id: EntityId,
        level: u16,
        own: Option<LevelExperience>,
    },
    #[serde(skip_deserializing)]
    EntityLooks {
        id: EntityId,
        appearance: Vec<u16>,
        equipment: Vec<EquippedItem>,
        form: u32,
        wear: Option<Vec<SlotWear>>,
    },
    #[serde(skip_deserializing)]
    ExperienceBonus {
        id: EntityId,
        times: u16,
    },
    #[serde(skip_deserializing)]
    ChatReceive {
        channel: ChatChannel,
        from_id: Option<EntityId>,
        from: String,
        text: String,
        sender: Option<ChatSender>,
        to: Option<String>,
    },
    #[serde(skip_deserializing)]
    ChatFail {
        reason: ChatFailReason,
    },
    Notice {
        kind: String,
        #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
        text: Option<StringId>,
        args: Vec<String>,
        literal: Option<String>,
        from: Option<String>,
    },
    #[serde(skip_deserializing)]
    AttackResult {
        attacker: EntityId,
        target: EntityId,
        result: AttackOutcome,
        damage: u32,
        target_hp_pct: u8,
        kind: Option<AttackKind>,
    },
    #[serde(skip_deserializing)]
    Death {
        id: EntityId,
        killer: Option<EntityId>,
    },
    #[serde(skip_deserializing)]
    Respawn {
        zone: ZoneId,
        position: [f32; 3],
        heading: Heading,
        hp: u32,
        mp: u32,
    },
    #[serde(skip_deserializing)]
    TargetHp {
        id: EntityId,
        hp: u32,
        hp_max: u32,
        change: i32,
    },
    #[serde(skip_deserializing)]
    GmResult {
        ok: bool,
        text: String,
    },
    #[serde(skip_deserializing)]
    SystemMessage {
        text: StringId,
        args: Vec<String>,
        style: SystemMessageStyle,
    },
    Inventory {
        #[serde(deserialize_with = "super::items::read_u64")]
        money: u64,
        weight: u32,
        capacity: u32,
        areas: Vec<AreaSize>,
        slots: Vec<ItemSlot>,
    },
    InventoryUpdate {
        reason: InventoryReason,
        changes: Vec<SlotChange>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        money: Option<u64>,
        weight: Option<InventoryWeight>,
        areas: Option<Vec<AreaSize>>,
        notice: Detail,
    },
    ItemResult {
        seq: u16,
        code: ItemCode,
        detail: Detail,
    },
    LootAvailable {
        bundle: EntityId,
        corpse: Option<EntityId>,
    },
    LootContents {
        bundle: EntityId,
        #[serde(deserialize_with = "super::items::read_u64")]
        money: u64,
        entries: Vec<LootEntry>,
    },
    LootClosed {
        bundle: EntityId,
        reason: LootCloseReason,
    },
    LootNotice {
        taker: Name,
        receiver: Name,
        item: u32,
        #[serde(deserialize_with = "super::items::read_u64")]
        count: u64,
    },
    NpcMenu {
        npc: EntityId,
        menu: u16,
        mall_shown: Option<bool>,
    },
    ShopOpen {
        npc: EntityId,
        shop: u32,
        currency: u8,
        tax_percent: i16,
        entries: Vec<ShopEntry>,
        grant: Option<ShopGrant>,
        pages: u8,
        page_size: u8,
    },
    RepairOpen {
        npc: EntityId,
        price_percent: u16,
    },
    NpcWindowClose {
        npc: EntityId,
        window: NpcWindow,
        code: Option<ItemCode>,
        detail: Detail,
    },
    StorageOpen {
        npc: EntityId,
        area: u8,
        size: u16,
        pages: u8,
        #[serde(deserialize_with = "super::items::read_u64")]
        money: u64,
        slots: Vec<ItemSlot>,
    },
    TradeAsked {
        from: EntityId,
        name: Name,
    },
    TradeState {
        state: TradePhase,
        partner: Option<TradePartner>,
        decided_self: bool,
        decided_partner: bool,
        reason: Option<TradeReason>,
        detail: Detail,
    },
    TradeOffers {
        side: TradeSide,
        items: Vec<TradeEntry>,
        #[serde(deserialize_with = "super::items::read_u64")]
        money: u64,
    },
    ServiceOpen {
        npc: EntityId,
        service: u16,
    },
    ServiceResult {
        seq: u16,
        service: u16,
        action: ServiceAction,
        code: ItemCode,
        outcome: u8,
        result: Option<ServiceItem>,
        detail: Detail,
    },
    /// ISV-083 (Q-1615): a performed service outcome's `npc_effect`, played on the NPC.
    ServiceEffect {
        npc: EntityId,
        effect: u32,
    },
    // Skills replies and updates (0x0810–0x081C).
    SkillCastStart {
        caster: EntityId,
        cast: u32,
        skill: u32,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        cast_time: f32,
        seq: Option<u16>,
    },
    SkillFire {
        caster: EntityId,
        cast: u32,
        skill: u32,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        item: Option<u32>,
        landing: f32,
        seq: Option<u16>,
        cooldown: Option<f32>,
    },
    SkillEffect {
        cast: u32,
        skill: u32,
        caster: Option<EntityId>,
        point: Option<[f32; 3]>,
        blocked: bool,
        /// The straight shot this landing answers (SKS-038, SKC-054, Q-2650); `None` for every other landing and tick.
        #[serde(default)]
        projectile: Option<u8>,
        entries: Vec<SkillHit>,
    },
    SkillFailed {
        seq: Option<u16>,
        cast: Option<u32>,
        skill: u32,
        code: SkillCode,
        detail: Detail,
        /// The familiar whose cast failed; `None` for the player's own (Q-1007, specs/4C SKS-089).
        caster: Option<EntityId>,
    },
    SkillInterrupted {
        caster: EntityId,
        cast: u32,
        reason: SkillInterruptedReason,
    },
    Cooldowns {
        full: bool,
        entries: Vec<CooldownEntry>,
    },
    StatusUpdate {
        full: bool,
        set: Vec<StatusEntry>,
        removed: Vec<u32>,
    },
    EntityStatuses {
        id: EntityId,
        statuses: Vec<EntityStatus>,
    },
    SkillPoints {
        reason: SkillPointsReason,
        free: u16,
        pages: Vec<SkillPagePoints>,
    },
    SkillResetResult {
        query: bool,
        code: SkillResetCode,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
        free: u16,
    },
    ClassChangeOffer {
        npc: EntityId,
        code: ClassChangeOfferCode,
        classes: Vec<u16>,
    },
    ClassChangeResult {
        code: ClassChangeResultCode,
        class: u16,
    },
    ClassChanged {
        id: EntityId,
        class: u16,
    },
    // NPCs, quests and parties (0x0A00).
    NpcDialog {
        npc: Option<EntityId>,
        token: u32,
        style: DialogStyle,
        window: Option<String>,
        #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
        title: Option<StrId>,
        #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
        fallback_title: Option<StrId>,
        #[serde(deserialize_with = "super::items::read_string_id")]
        text: StrId,
        args: Args,
        portrait: u32,
        choices: Vec<DialogChoice>,
        quest: Option<DialogQuest>,
        close_after: Option<u16>,
        sound: Option<u32>,
        /// Further pages of `text`, sharing its `args` (NQP-029; at most 7).
        #[serde(default, deserialize_with = "read_string_ids")]
        pages: Vec<StrId>,
    },
    NpcPrompt {
        npc: Option<EntityId>,
        token: u32,
        #[serde(deserialize_with = "super::items::read_string_id")]
        text: StrId,
        args: Args,
        kind: PromptKind,
        min: i64,
        max: i64,
        max_len: u8,
    },
    NpcDialogClose {
        token: u32,
        reason: DialogCloseReason,
    },
    NpcQuestList {
        npc: EntityId,
        #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
        title: Option<StrId>,
        #[serde(deserialize_with = "super::items::read_string_id")]
        text: StrId,
        args: Args,
        quests: Vec<NpcQuest>,
        more: bool,
        /// Entries that follow `quests` (the trailing `extra`, Q-1828); empty when absent.
        #[serde(default)]
        extra: Vec<NpcQuest>,
        /// The NPC's quest-list portrait (the trailing `portrait`, Q-1938); 0 (none) when absent.
        #[serde(default)]
        portrait: u32,
    },
    StatResetResult {
        query: bool,
        code: StatResetCode,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
        free_points: u32,
        detail: Detail,
    },
    WarpList {
        token: u32,
        source: WarpSource,
        source_id: u32,
        entries: Vec<WarpEntry>,
    },
    WarpResult {
        id: u32,
        #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
        name: Option<StrId>,
        code: WarpCode,
        args: Args,
        detail: Detail,
    },
    ObjectResult {
        event_id: u32,
        service: ObjectService,
        code: ObjectCode,
    },
    QuestList {
        part: u8,
        parts: u8,
        records: Vec<QuestRecord>,
    },
    QuestUpdate {
        record: QuestRecord,
        deleted: bool,
        reason: QuestUpdateReason,
    },
    QuestCounter {
        quest: u32,
        index: u8,
        value: u32,
    },
    QuestResult {
        seq: Option<u16>,
        quest: u32,
        code: QuestCode,
        detail: Detail,
    },
    QuestReward {
        quest: u32,
        rewards: Vec<QuestRewardEntry>,
    },
    QuestMapOpen {
        location: u32,
    },
    PartyInvited {
        #[serde(deserialize_with = "super::items::read_u64")]
        from: CharId,
        name: Name,
        level: u16,
        class: u16,
        expires: u16,
    },
    PartyRefused {
        name: Name,
        code: PartyCode,
        detail: Detail,
    },
    PartyMember {
        member: Member,
    },
    PartyRemoved {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
        reason: PartyRemovedReason,
    },
    PartyDisbanded {
        reason: PartyDisbandedReason,
    },
    PartyLeader {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
    },
    PartyVitals {
        vitals: Vec<PartyVital>,
    },
    PartyMemberInfo {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
        level: u16,
        class: u16,
        zone: ZoneId,
        online: bool,
        entity: Option<EntityId>,
    },
    PartyStatus {
        #[serde(deserialize_with = "super::items::read_u64")]
        member: CharId,
        kind: u8,
        on: bool,
    },
    PartyPositions {
        positions: Vec<PartyPosition>,
    },
    PartyInfo {
        party: u32,
        #[serde(deserialize_with = "super::items::read_u64")]
        leader: CharId,
        loot: PartyLootMode,
        max_size: u8,
    },
    PartyResult {
        code: PartyCode,
        detail: Detail,
    },
    BoardList {
        page: u16,
        pages: u16,
        entries: Vec<BoardEntry>,
    },
    BoardResult {
        action: BoardAction,
        kind: BoardKind,
        code: PartyCode,
    },
    BoardJoinAsked {
        #[serde(deserialize_with = "super::items::read_u64")]
        from: CharId,
        name: Name,
        level: u16,
        class: u16,
    },
    BoardJoinDeclined {
        leader: Name,
        code: PartyCode,
    },
    // War state and board (0x0D01–0x0D10).
    WarState {
        war: WarId,
        state: WarPhase,
        zones: Vec<ZoneId>,
        seconds: Option<u32>,
        winner: Option<u8>,
        last_winner: Option<u8>,
    },
    WarObjectives {
        war: WarId,
        owners: Vec<ObjectiveOwner>,
    },
    WarObjectiveChange {
        war: WarId,
        index: u8,
        owner: u8,
    },
    WarScore {
        war: WarId,
        scores: Vec<NationScore>,
    },
    WarCounts {
        war: WarId,
        zone: ZoneId,
        counts: Vec<NationCount>,
    },
    Timer {
        slot: u8,
        kind: u16,
        seconds: Option<u32>,
        value: Option<i32>,
    },
    EventMarks {
        war: WarId,
        npcs: Vec<EntityId>,
        player: Option<EntityId>,
    },
    Board {
        npc: EntityId,
        sections: Vec<BoardSection>,
    },

    // Duels and arenas (0x0D30–0x0D3E).
    DuelState {
        state: DuelPhase,
        other: Option<Name>,
        code: WkcCode,
        result: Option<DuelResult>,
    },
    ArenaList {
        npc: EntityId,
        page: u8,
        pages: u8,
        rooms: Vec<ArenaRoom>,
    },
    ArenaResult {
        op: ArenaOp,
        code: WkcCode,
    },
    Lobby {
        room: u16,
        name: String,
        manager: Name,
        kind: ArenaKind,
        stadium: u8,
        rule: u8,
        #[serde(deserialize_with = "super::items::read_u64")]
        stake: u64,
        manager_is_you: bool,
    },
    LobbyMembers {
        groups: Vec<LobbyGroup>,
    },
    LobbyResult {
        action: LobbyAction,
        code: WkcCode,
    },
    LobbyChat {
        from: Option<Name>,
        text: String,
    },
    LobbyBets {
        slots: Vec<BetSlot>,
        code: WkcCode,
    },

    // Reports and questions (0x0D40–0x0D47).
    ReportResult {
        code: WkcCode,
    },
    /// WAR-086 (Q-2533): the reporter's name, the charge and the report's date (as `ReportRow.date`).
    Reported {
        reporter: Name,
        charge: String,
        #[serde(deserialize_with = "super::items::read_u64")]
        date: UtcTime,
    },
    ReportList {
        page: u16,
        pages: u16,
        rows: Vec<ReportRow>,
        code: WkcCode,
    },
    ReportVoteResult {
        report: u32,
        code: WkcCode,
    },
    Question {
        op: QuestionOp,
        name: Option<Name>,
        text: Option<String>,
        count: Option<u16>,
        code: Option<WkcCode>,
    },

    // Rulers and map votes (0x0D50–0x0D5A).
    RulerOpen {
        npc: EntityId,
        window: RulerWindow,
        ruler: Option<Name>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        treasury: Option<u64>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        fund: Option<u64>,
        is_ruler: bool,
    },
    ElectionReply {
        op: ElectionOp,
        code: WkcCode,
        phase: Option<ElectionPhase>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        starts: Option<UtcTime>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        ends: Option<UtcTime>,
        nominees: Vec<ElectionNominee>,
        text: Option<String>,
    },
    ImpeachReply {
        op: ImpeachReplyOp,
        code: WkcCode,
        phase: Option<ImpeachPhase>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        ends: Option<UtcTime>,
        names: Vec<Name>,
    },
    RulerCommandResult {
        command: RulerCommand,
        code: WkcCode,
    },
    TreasuryReply {
        op: TreasuryOp,
        code: WkcCode,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        amount: Option<u64>,
        rate: Option<u8>,
        text: Option<String>,
    },
    MapVoteReply {
        npc: EntityId,
        op: MapVoteReplyOp,
        code: WkcCode,
        closes_in: Option<u32>,
        zones: Vec<MapVotes>,
        voted: Option<ZoneId>,
    },

    // Siege and cloaks (0x0D70–0x0D76).
    SiegeOpen {
        npc: EntityId,
        window: SiegeWindow,
        castle: u8,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        tax: Option<u64>,
    },
    SiegeReply {
        op: SiegeOp,
        code: WkcCode,
        castle: u8,
        clans: Vec<SiegeClan>,
        applicants: u16,
        chosen: u8,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        fee: Option<u64>,
        schedule: Vec<SiegeSchedule>,
        rates: Vec<SiegeRate>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        collected: Option<u64>,
        own_listed: bool,
    },
    CastleOwner {
        castle: u8,
        owner: Option<ClanTag>,
    },
    CloakList {
        npc: EntityId,
        cloaks: Vec<CloakOffer>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        tint_points: Option<u64>,
    },
    CloakResult {
        cloak: u16,
        code: WkcCode,
    },
    /// WKC-150: an event room's state; the client keeps it as an event until the panel that draws it exists.
    RoomEventState {
        event: u16,
        phase: RoomEventPhase,
        code: WkcCode,
        joined: u16,
        scores: Vec<NationScore>,
        winner: Option<u8>,
        seconds: Option<u32>,
    },

    // Helper and guide (0x0E00).
    TownResult {
        seq: u16,
        code: TownCode,
    },
    MoneyBonus {
        id: EntityId,
        times: u16,
    },
    // Event strip and story scenes (0x0D20 and 0x1120).
    StripItems {
        op: StripOp,
        #[serde(default)]
        items: Vec<StripItem>,
        #[serde(default)]
        keys: Vec<String>,
    },
    ServerClock {
        #[serde(deserialize_with = "super::items::read_u64")]
        utc: UtcTime,
        offset_minutes: i16,
    },
    NoticeLines {
        lines: Vec<String>,
    },
    EventJoinResult {
        war: WarId,
        joined: bool,
        code: WkcCode,
    },
    StoryScene {
        scene: u32,
    },

    // Clans: membership, duties, notice, lists, transfer.
    ClanCreateOpen {},
    ClanInvited {
        invite: u32,
        clan: ClanName,
        inviter: Name,
    },
    ClanMembers {
        max: u16,
        members: Vec<ClanMember>,
    },
    ClanInfo {
        duty: u8,
        clan: Option<ClanRecord>,
    },
    ClanEvent {
        kind: ClanEventKind,
        name: Option<Name>,
        other: Option<ClanName>,
        value: Option<i64>,
    },
    ClanRelations {
        relations: Vec<ClanRelation>,
    },
    ClanTransferCandidates {
        names: Vec<Name>,
    },

    // Clan points.
    ClanPoints {
        ok: bool,
        #[serde(deserialize_with = "super::items::read_u64")]
        counter: u64,
        #[serde(deserialize_with = "super::items::read_u64")]
        points: u64,
        method: ClanMethod,
    },
    ClanDonations {
        entries: Vec<ClanDonation>,
    },

    // Alliances and symbols.
    AllianceInvited {
        invite: u32,
        clan: ClanName,
        chief: Name,
    },
    AllianceList {
        leader: ClanId,
        clans: Vec<AllianceClan>,
        /// CSC-052, CSS-072A (Q-2447): the alliance's notice.
        #[serde(default)]
        notice: String,
    },
    SymbolAllowed {
        code: SocialCode,
        version: u16,
        #[serde(deserialize_with = "super::items::read_u64")]
        cost: u64,
    },
    ClanSymbol {
        clan: ClanId,
        version: u16,
        width: u8,
        height: u8,
        pixels: Vec<u8>,
    },

    // Clan wars, battles and entity social tags.
    ClanWarChallenged {
        challenge: u32,
        kind: ClanWarKind,
        clan: ClanName,
        chief: Name,
    },
    ClanWarState {
        kind: ClanWarKind,
        state: ClanWarPhase,
        opponent: ClanId,
        opponent_name: ClanName,
        result: Option<ClanWarResult>,
        by_surrender: bool,
        wins: u32,
        losses: u32,
    },
    EntitySocial {
        id: EntityId,
        social: SocialTag,
    },

    // Shared social results and entity names.
    SocialResult {
        action: SocialAction,
        code: SocialCode,
        name: Option<ClanName>,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        amount: Option<u64>,
        #[serde(deserialize_with = "super::items::read_u64_list")]
        ids: Vec<u64>,
        detail: Detail,
    },
    EntityName {
        id: EntityId,
        name: Name,
    },

    // Friends and block list.
    FriendList {
        friends: Vec<FriendEntry>,
    },
    FriendStatus {
        name: Name,
        old_name: Option<Name>,
        online: bool,
        party: bool,
        removed: bool,
    },
    BlockList {
        names: Vec<Name>,
    },

    // Letters.
    MailNotify {
        unread: u16,
        letters: u16,
        capacity: u16,
        arrived: bool,
    },
    MailList {
        capacity: u16,
        letters: Vec<LetterHead>,
    },
    MailBody {
        #[serde(deserialize_with = "super::items::read_u64")]
        id: u64,
        text: Text1k,
        item: Option<ItemInst>,
    },

    // Chat rooms.
    RoomState {
        room: u32,
        name: String,
        owner: Name,
        owner_id: EntityId,
        limit: u8,
        locked: bool,
        members: Vec<Name>,
    },
    RoomEvent {
        kind: RoomEventKind,
        name: Option<Name>,
    },
    RoomLine {
        from: Name,
        text: String,
    },

    // Companions (0x0901–0x090E).
    FamiliarRecords {
        full: bool,
        records: Vec<FamiliarRecord>,
        #[serde(deserialize_with = "super::items::read_u64_list")]
        removed: Vec<u64>,
    },
    CompanionInfo {
        id: EntityId,
        role: CompanionRole,
        kind: u16,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        serial: Option<u64>,
        name: Name,
        level: u16,
        stance: Stance,
        stances: Vec<Stance>,
        hp: u32,
        hp_max: u32,
        mp: u32,
        mp_max: u32,
        satiety: Option<u16>,
        progress: Option<u16>,
        attack: u32,
        defence: u32,
        resists: Vec<u16>,
        expires: Option<u32>,
        replaced: bool,
    },
    CompanionGone {
        id: EntityId,
        #[serde(default, deserialize_with = "super::items::read_optional_u64")]
        serial: Option<u64>,
        reason: CompanionGoneReason,
    },
    CompanionVitals {
        id: EntityId,
        hp: u32,
        hp_max: u32,
        mp: u32,
        mp_max: u32,
        satiety: Option<u16>,
    },
    FamiliarProgress {
        id: EntityId,
        level: u16,
        progress: u16,
        change: i64,
        levelled: bool,
        attack: u32,
        defence: u32,
        resists: Vec<u16>,
    },
    CompanionCommandResult {
        seq: u16,
        companion: Option<EntityId>,
        command: CompanionCommand,
        code: CompanionCode,
        stance: Option<Stance>,
        detail: Detail,
    },
    CompanionStanceChanged {
        id: EntityId,
        stance: Stance,
        reason: CompanionStanceReason,
    },
    CompanionTarget {
        id: EntityId,
        target: Option<EntityId>,
    },
    FamiliarFeedResult {
        seq: u16,
        code: ItemCode,
        gain: u16,
        satiety: u16,
        detail: Detail,
    },
    CompanionSpeech {
        id: EntityId,
        message: u32,
        owner: Name,
    },

    // Stalls and mall (0x0F01–0x0F25).
    StallPlaces {
        state: StallState,
        places: Vec<StallOwnPlace>,
    },
    StallSign {
        owner: EntityId,
        open: bool,
        style: u8,
        title: String,
        board: Vec<u32>,
    },
    StallContents {
        owner: EntityId,
        open: bool,
        code: ItemCode,
        title: String,
        places: Vec<StallPlace>,
    },
    StallSold {
        buyer: Name,
        item: u32,
        count: u32,
        #[serde(deserialize_with = "super::items::read_u64")]
        price: u64,
        #[serde(deserialize_with = "super::items::read_u64")]
        received: u64,
    },
    MallOpen {
        #[serde(deserialize_with = "super::items::read_u64")]
        balance: u64,
        offers: Vec<MallOffer>,
    },
    MallBalance {
        #[serde(deserialize_with = "super::items::read_u64")]
        balance: u64,
    },
    MallClosed {
        code: ItemCode,
        detail: Detail,
    },

    // Item extras (0x1001–0x1046).
    FormChoiceOpen {
        token: u32,
        list: u16,
        skill: u32,
        rows: Vec<u32>,
    },
    FormChoiceClose {
        token: u32,
        reason: FormChoiceCloseReason,
    },
    FortuneOpen {
        npc: Option<EntityId>,
        token: u32,
        cards: u8,
    },
    FortuneCard {
        token: u32,
        fortune: u16,
    },
    FortuneClose {
        token: u32,
        reason: FortuneCloseReason,
    },
    ItemShowcase {
        item: u32,
        durability: Option<u32>,
        delay: f32,
        text: Detail,
    },
    FeatureOpen {
        window: FeatureWindow,
        npc: Option<EntityId>,
        arg: u8,
    },
    SealCandidates {
        mode: SealMode,
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        slots: Vec<SealCandidate>,
    },
    SealInfo {
        #[serde(deserialize_with = "super::items::read_u64")]
        serial: u64,
        character: CharacterSummary,
        stats: Vec<StatValue>,
        free_stat_points: u16,
        free_skill_points: u16,
        pages: Vec<SealSkillPage>,
        #[serde(deserialize_with = "super::items::read_u64")]
        money: u64,
        places: Vec<SealPlace>,
    },
    SealRecords {
        full: bool,
        records: Vec<SealRecord>,
        #[serde(deserialize_with = "super::items::read_u64_list")]
        removed: Vec<u64>,
    },

    // Sale board (0x1101–0x1105).
    SaleBoardList {
        kind: SaleKind,
        page: u16,
        pages: u16,
        total: u16,
        posts: Vec<SalePost>,
        open: bool,
        npc: Option<EntityId>,
    },

    // Name changes and rankings.
    NameChangeOpen {
        ticket: u32,
        kind: NameChangeKind,
        reason: NameChangeReason,
    },
    RankingPage {
        ranking: u8,
        page: u16,
        pages: u16,
        #[serde(deserialize_with = "super::items::read_u64")]
        computed: u64,
        entries: Vec<RankEntry>,
        own: Option<OwnRank>,
    },
}

/// The character's initial state in EnterWorld, including all CharSummary fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharState {
    pub id: CharId,
    pub name: String,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub level: u16,
    pub zone: ZoneId,
    pub appearance: Vec<u16>,
    pub equipment: Vec<EquippedItem>,
    pub hp: u32,
    pub hp_max: u32,
    pub mp: u32,
    pub mp_max: u32,
    pub stats: Vec<StatValue>,
    pub experience: u64,
    pub experience_next: u64,
    pub flags: u32,
    pub social: Option<SocialTag>,
}

impl From<CharacterState> for CharState {
    fn from(state: CharacterState) -> Self {
        let summary = state.summary;
        Self {
            id: summary.id,
            name: summary.name,
            nation: summary.nation,
            race: summary.race,
            class: summary.class,
            level: summary.level,
            zone: summary.zone,
            appearance: summary.appearance,
            equipment: summary.equipment,
            hp: state.hp,
            hp_max: state.hp_max,
            mp: state.mp,
            mp_max: state.mp_max,
            stats: state
                .stats
                .into_iter()
                .map(|(id, value)| StatValue { id, value })
                .collect(),
            experience: state.experience,
            experience_next: state.experience_next,
            flags: state.flags,
            social: state.social,
        }
    }
}

impl From<CharState> for CharacterState {
    fn from(state: CharState) -> Self {
        Self {
            summary: CharacterSummary {
                id: state.id,
                name: state.name,
                nation: state.nation,
                race: state.race,
                class: state.class,
                level: state.level,
                zone: state.zone,
                appearance: state.appearance,
                equipment: state.equipment,
            },
            hp: state.hp,
            hp_max: state.hp_max,
            mp: state.mp,
            mp_max: state.mp_max,
            stats: state
                .stats
                .into_iter()
                .map(|stat| (stat.id, stat.value))
                .collect(),
            experience: state.experience,
            experience_next: state.experience_next,
            flags: state.flags,
            social: state.social,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatValue {
    pub id: u16,
    pub value: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnPlayer {
    pub race: u16,
    pub class: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotWear {
    pub slot: u8,
    pub percent: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Standing {
    pub title: u16,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnCompanion {
    pub owner: EntityId,
    pub role: CompanionRole,
    pub kind: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelExperience {
    pub experience: u64,
    pub experience_next: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatSender {
    pub nation: u8,
    pub gm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveMode {
    Stop,
    Walk,
    Run,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityKind {
    Player,
    Npc,
    Monster,
    Item,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DespawnReason {
    OutOfRange,
    Left,
    Died,
    Zone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionRole {
    Familiar,
    Guard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatChannel {
    Say,
    Shout,
    Whisper,
    Nation,
    Gm,
    Party,
    Clan,
    Alliance,
    Command,
    Stall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatFailReason {
    NoSuchPlayer,
    Muted,
    RateLimited,
    TooLong,
    Blocked,
    NoChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackOutcome {
    Hit,
    Miss,
    Critical,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackKind {
    Strike,
    Ranged,
    Special,
}

/// MSG-010 masks for CharState.flags, EntitySpawn.state and EntityState.state.
pub mod state_bits {
    pub const DEAD: u32 = 1 << 0;
    pub const SITTING: u32 = 1 << 1;
    pub const HIDDEN: u32 = 1 << 2;
    pub const GM: u32 = 1 << 3;
    pub const PROTECTED: u32 = 1 << 4;
    pub const STUNNED: u32 = 1 << 5;
    pub const ROOTED: u32 = 1 << 6;
    pub const SILENCED: u32 = 1 << 7;
    pub const OPEN: u32 = 1 << 8;
    pub const PARTY_LEADER: u32 = 1 << 9;
    pub const IN_PARTY: u32 = 1 << 10;

    pub const RECRUIT_MASK: u32 = 0b11 << 11;
    pub const RECRUIT_NONE: u32 = 0;
    pub const RECRUIT_SEEKING: u32 = 0b01 << 11;
    pub const RECRUITING: u32 = 0b10 << 11;

    pub const RESERVED_MASK: u32 = 0b111 << 13;
    pub const PROFILE_MASK: u32 = 0xffff << 16;
}
