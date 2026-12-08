use cs_formats::strings::player::{NameFilter, NameRule, NameUse};
use cs_formats::table::{KeyRef, RowRef, Value};
use cs_profile::engine::{
    front::{CreationRow, CreationTables, character_slots},
    server::CREATION_STAT_LIMITS,
};
use cs_proto::{
    CharSummary, CharacterList, CreateCharacter, CreateCharacterReason, CreateCharacterResult,
    DeleteCharacter, DeleteCharacterReason,
};
use cs_storage::{
    AccountId, CharId, Character, CharacterState, CharacterSummary, EnqueueError, NewCharacter, ReplyError,
    StatValue, StorageError, StorageHandle, WorldId, names_match,
};

use crate::content::ContentBundle;
use crate::login::now;

use super::WorldData;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CharacterError {
    #[error(transparent)]
    Enqueue(#[from] EnqueueError),
    #[error(transparent)]
    Storage(#[from] ReplyError),
    #[error("could not prepare the character's world state")]
    Preparation,
}

pub(crate) struct Characters {
    pub(crate) slots: u8,
    pub(crate) one_nation: bool,
    /// CHA-002 (Q-1334): the money a new character carries.
    start_money: u64,
    delete: bool,
    delete_max_level: u16,
    rules: NameRule,
    filter: NameFilter,
    creation: CreationTables,
    stat_ids: Vec<u16>,
}

impl std::fmt::Debug for Characters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Characters")
            .field("slots", &self.slots)
            .finish_non_exhaustive()
    }
}

impl Characters {
    pub(crate) fn new(content: &ContentBundle) -> Self {
        let profile = &content.profile;
        let creation = profile.front_data().creation.clone();
        let mut stats: Vec<_> = creation
            .table("creation_stats")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let KeyRef::U32(id) = row.key() else { return None };
                Some((uint(row, "order")?, u16::try_from(id).ok()?))
            })
            .collect();
        stats.sort_unstable();
        Self {
            slots: character_slots(profile),
            one_nation: profile.bool("characters.one_nation_per_account").unwrap_or(false),
            // The profile bounds it by inventory.money_max (ISV-022); 0 is the schema default.
            start_money: profile
                .int(cs_profile::engine::server::START_MONEY)
                .and_then(|money| u64::try_from(money).ok())
                .unwrap_or(0),
            delete: profile.bool("characters.delete").unwrap_or(true),
            delete_max_level: profile
                .int("characters.delete_max_level")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(0),
            rules: content.name_rule(),
            filter: content.name_filter(),
            creation,
            stat_ids: stats.into_iter().map(|(_, id)| id).collect(),
        }
    }

    pub(crate) async fn list(
        &self,
        storage: &StorageHandle,
        account: AccountId,
        world: WorldId,
    ) -> Result<CharacterList, CharacterError> {
        let characters = storage.list_characters(account, world)?.await?;
        let mut slots = vec![None; usize::from(self.slots)];
        for character in characters {
            if let Some(slot) = slots.get_mut(usize::from(character.slot)) {
                *slot = Some(summary(character));
            }
        }
        Ok(CharacterList { slots })
    }

    pub(crate) async fn listed(
        &self,
        storage: &StorageHandle,
        account: AccountId,
        world: WorldId,
        id: CharId,
    ) -> Result<Option<Character>, CharacterError> {
        // The wire supports u64 IDs, whereas SQLite stores signed IDs.
        if i64::try_from(id.0).is_err() {
            return Ok(None);
        }
        Ok(storage.load_character(id)?.await?.filter(|character| {
            character.world == world
                && character
                    .summary()
                    .is_some_and(|summary| summary.account_id == account && summary.slot < self.slots)
        }))
    }

    fn allocation(&self, request: &CreateCharacter) -> Option<Vec<StatValue>> {
        let [face, hair] = request.appearance.as_slice() else {
            return None;
        };
        let (face, hair) = (u8::try_from(*face).ok()?, u8::try_from(*hair).ok()?);
        let (nation, race, class) = (
            u32::from(request.nation),
            u32::from(request.race),
            u32::from(request.class),
        );
        if !self.creation_class_allowed(nation, class) || request.stats.len() != self.stat_ids.len() {
            return None;
        }
        let spent: Vec<_> = self
            .stat_ids
            .iter()
            .map(|id| {
                let mut matches = request.stats.iter().filter(|value| value.id == *id);
                let value = matches.next()?;
                matches.next().is_none().then_some(value.points)
            })
            .collect::<Option<_>>()?;
        if !self
            .creation
            .permits_creation(nation, race, class, face, hair, &spent)
        {
            return None;
        }
        let row = self.creation.creation(race, class)?;
        Some(self.allocated_stats(&row, spent))
    }

    fn creation_class_allowed(&self, nation: u32, class: u32) -> bool {
        self.creation.nation_ids().contains(&nation)
            && self.creation.class_ids().contains(&class)
            && self
                .creation
                .table("classes")
                .and_then(|table| table.get(class))
                .is_none_or(|row| {
                    uint(row, "create_slot").is_some() && uint(row, "nation").is_none_or(|id| id == nation)
                })
    }

    fn allocated_stats(&self, row: &CreationRow, spent: Vec<u16>) -> Vec<StatValue> {
        self.stat_ids
            .iter()
            .zip(&row.base)
            .zip(spent)
            .map(|((&id, base), points)| StatValue {
                id,
                value: base.saturating_add(i32::from(points)),
            })
            .collect()
    }

    /// Choose one legal allocation for a structural check of this creation choice.
    pub(crate) fn playability_stats(
        &self,
        nation: u8,
        race: u16,
        class: u16,
        row: &CreationRow,
    ) -> Option<Vec<StatValue>> {
        let (nation, race, class) = (u32::from(nation), u32::from(race), u32::from(class));
        if !self.creation_class_allowed(nation, class) {
            return None;
        }
        let limits = self.creation.table(CREATION_STAT_LIMITS);
        let bounds: Vec<_> = self
            .stat_ids
            .iter()
            .map(|&id| {
                let limit = limits.and_then(|table| table.get(u32::from(id)));
                let min = limit.and_then(|row| uint(row, "min_points")).unwrap_or(0);
                let max = limit
                    .and_then(|row| uint(row, "max_points"))
                    .unwrap_or(u32::from(row.points));
                (min, max)
            })
            .collect();
        let mut remaining = u32::from(row.points).checked_sub(bounds.iter().map(|(min, _)| min).sum())?;
        let spent = bounds
            .into_iter()
            .map(|(min, max)| {
                let added = remaining.min(max.checked_sub(min)?);
                remaining -= added;
                u16::try_from(min + added).ok()
            })
            .collect::<Option<Vec<_>>>()?;
        (remaining == 0 && self.creation.permits_creation(nation, race, class, 0, 0, &spent))
            .then(|| self.allocated_stats(row, spent))
    }

    pub(crate) fn creation_base(&self, character: &cs_storage::Character) -> Option<Vec<StatValue>> {
        let row = self
            .creation
            .creation(character.race.into(), character.class.into())?;
        Some(
            self.stat_ids
                .iter()
                .zip(row.base)
                .map(|(&id, value)| StatValue { id, value })
                .collect(),
        )
    }

    pub(crate) async fn create(
        &self,
        data: &WorldData,
        storage: &StorageHandle,
        account: AccountId,
        world: &crate::net::HostedWorld,
        request: CreateCharacter,
    ) -> Result<CreateCharacterResult, CharacterError> {
        use CreateCharacterReason as Reason;
        let fail = |result| {
            Ok(CreateCharacterResult {
                result,
                summary: None,
            })
        };
        if request.slot >= self.slots {
            return fail(Reason::NotAllowed);
        }
        let characters = storage.list_characters(account, world.config.id)?.await?;
        if characters.iter().any(|character| character.slot == request.slot) {
            return fail(Reason::SlotUsed);
        }
        let Ok(name) = self.rules.check(&request.name) else {
            return fail(Reason::NameInvalid);
        };
        if name.len() > 32
            || name.len() > storage.limits().max_name_bytes
            || self.filter.is_blocked(NameUse::Character, &name)
        {
            return fail(Reason::NameInvalid);
        }
        if !storage
            .name_available(world.config.id, name.as_str(), now())?
            .await?
        {
            return fail(Reason::NameTaken);
        }
        if self.one_nation
            && characters
                .iter()
                .any(|character| character.nation != request.nation)
        {
            return fail(Reason::NotAllowed);
        }
        let Some(stats) = self.allocation(&request) else {
            return fail(Reason::NotAllowed);
        };
        let start = data
            .start_zone(request.nation, &world.zones)
            .ok_or(CharacterError::Preparation)?;
        let creation = self
            .creation
            .creation(u32::from(request.race), u32::from(request.class))
            .ok_or(CharacterError::Preparation)?;
        let mut equipment = data
            .simulation
            .inventory
            .starting_equipment(&creation, u64::try_from(now()).unwrap_or_default());
        if !equipment.is_empty() {
            let counters = storage.reserve_item_serials(world.config.id)?.await?;
            let prefix = u64::from(world.config.id) << 48;
            for (slot, counter) in equipment.iter_mut().zip(counters) {
                slot.item.serial = prefix | counter;
            }
        }
        // CHA-002: level 1, experience 0, hp and mp at the first derivation's maxima, the free pools
        // empty (only the creation stats are stored), every counter 0 and the profile's starting money.
        let mut state = CharacterState {
            stats,
            money: self.start_money,
            inventory: equipment.into(),
            ..CharacterState::default()
        };
        (state.hp, state.mp) = data
            .stats
            .vitals(&name, request.race, request.class, start, &state)
            .await?;
        let character = NewCharacter {
            account_id: account,
            world: world.config.id,
            slot: request.slot,
            name,
            nation: request.nation,
            race: request.race,
            class: request.class,
            appearance: request.appearance,
            state,
        };
        match storage.create_character(character)?.await {
            Ok(created) => Ok(CreateCharacterResult {
                result: Reason::Ok,
                summary: created.summary().map(summary),
            }),
            Err(ReplyError::Storage(StorageError::SlotOccupied { .. })) => fail(Reason::SlotUsed),
            Err(ReplyError::Storage(
                StorageError::CharacterNameHeld { .. } | StorageError::CharacterNameTaken { .. },
            )) => fail(Reason::NameTaken),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) async fn delete(
        &self,
        storage: &StorageHandle,
        account: AccountId,
        world: &crate::net::HostedWorld,
        clans: Option<&crate::clans::api::ClanService>,
        message: DeleteCharacter,
    ) -> Result<DeleteCharacterReason, CharacterError> {
        use DeleteCharacterReason as Reason;
        if !self.delete {
            return Ok(Reason::NotAllowed);
        }
        let Some(character) = self
            .listed(storage, account, world.config.id, CharId(message.id))
            .await?
        else {
            return Ok(Reason::NotFound);
        };
        if self.delete_max_level != 0 && character.state.level > self.delete_max_level {
            return Ok(Reason::LevelTooHigh);
        }
        if !names_match(&character.name, &message.confirm_name) {
            return Ok(Reason::NameMismatch);
        }
        if let Some(service) = clans
            && let Some(result) = service.delete_member(character.id).await
        {
            return Ok(if result.is_ok() {
                Reason::Ok
            } else {
                Reason::NotAllowed
            });
        }
        match storage.delete_character(character.id)?.await {
            Ok(_) => Ok(Reason::Ok),
            Err(ReplyError::Storage(StorageError::CharacterNotFound)) => Ok(Reason::NotFound),
            Err(error) => Err(error.into()),
        }
    }
}

fn summary(character: CharacterSummary) -> CharSummary {
    CharSummary {
        id: character.id.0,
        name: character.name,
        nation: character.nation,
        race: character.race,
        class: character.class,
        level: character.level,
        zone: character.zone,
        appearance: character.appearance,
        equipment: Vec::new(),
    }
}

pub(super) fn uint(row: RowRef<'_>, key: &str) -> Option<u32> {
    match row.get(key)? {
        Value::UInt(value) => u32::try_from(value).ok(),
        _ => None,
    }
}
