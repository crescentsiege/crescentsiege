//! CSS-158 access to clan membership, rankings, and reserved cloak changes.

use cs_proto::{ClanTag, SiegeClan, WkcCode};
use cs_storage::{CharId, castles::CloakPurchase, clans::Clan};

use super::{
    ChangeReply, Group, Planned,
    api::{ClanError, ClanService},
    requests::rule_clan,
};

impl ClanService {
    pub(crate) fn clan_for(&self, character: CharId) -> Option<Clan> {
        Some(self.0.lock().group(character)?.record.clone())
    }

    pub(crate) fn siege_rank(&self, clan: u32) -> Option<u16> {
        self.0
            .lock()
            .clans
            .get(&clan)
            .map(|group| group.record.ranking)
            .filter(|&rank| rank != 0)
    }

    pub(crate) fn siege_clan(&self, id: u32) -> Option<SiegeClan> {
        self.0.lock().clans.get(&id).map(siege_clan)
    }

    pub(crate) fn siege_allies(&self, clan: u32, owner: u32) -> bool {
        let state = self.0.lock();
        let Some((a, b)) = state.clans.get(&clan).zip(state.clans.get(&owner)) else {
            return false;
        };
        clan == owner || (a.record.alliance != 0 && a.record.alliance == b.record.alliance)
    }

    pub(crate) fn siege_defenders(&self, owner: u32) -> Vec<SiegeClan> {
        let state = self.0.lock();
        let Some(group) = state.clans.get(&owner) else {
            return Vec::new();
        };
        std::iter::once(group)
            .chain(
                state
                    .alliance_clans(group.record.alliance)
                    .filter(|clan| clan.record.id != owner),
            )
            .take(64)
            .map(siege_clan)
            .collect()
    }

    pub(crate) fn siege_clan_view(&self, id: u32) -> Option<cs_script::Value> {
        let state = self.0.lock();
        let group = state.clans.get(&id)?;
        Some(rule_clan(
            &group.record,
            group.member_count(),
            self.0.settings.member_max(group.record.tier),
        ))
    }

    pub(crate) fn reserve_cloak_purchase(
        &self,
        chief: CharId,
        purchase: impl FnOnce(&Clan) -> Result<CloakPurchase, WkcCode>,
    ) -> Result<(Planned, CloakPurchase), WkcCode> {
        let mut state = self.0.lock();
        let group = state.group(chief).ok_or(WkcCode::NotMember)?;
        if group.record.chief != chief {
            return Err(WkcCode::NotLeader);
        }
        let purchase = purchase(&group.record)?;
        let mut change = group.change();
        change.clan.points -= purchase.points;
        change.clan.cloak = purchase.cloak;
        change.clan.cloak_colour = purchase.colour;
        if purchase.points != 0 {
            self.regrade(&mut change.clan, group.member_count(), &self.0.rules, true);
        }
        let points = i64::try_from(purchase.points).map_err(|_| WkcCode::Invalid)?;
        let mut plan = Planned::update(None, change, ChangeReply::CloakPurchase(points));
        self.reserve(&mut state, &mut plan).map_err(|_| WkcCode::Busy)?;
        Ok((plan, purchase))
    }

    pub(crate) fn reserve_cloak_strip(
        &self,
        clan: u32,
        strip: impl FnOnce(u16) -> bool,
    ) -> Result<Option<Planned>, ClanError> {
        let mut state = self.0.lock();
        let Some(group) = state.clans.get(&clan).filter(|group| strip(group.record.cloak)) else {
            return Ok(None);
        };
        let mut change = group.change();
        change.clan.cloak = 0;
        change.clan.cloak_colour = 0;
        let mut plan = Planned::update(None, change, ChangeReply::Cloak);
        self.reserve(&mut state, &mut plan).map_err(ClanError::Refused)?;
        Ok(Some(plan))
    }
}

fn siege_clan(group: &Group) -> SiegeClan {
    SiegeClan {
        clan: ClanTag {
            clan: group.record.id,
            name: group.record.name.clone(),
            symbol: group.record.symbol.version,
        },
        nation: group.record.nation,
        members: group.member_count(),
    }
}
