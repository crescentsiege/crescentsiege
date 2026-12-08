//! Clan cloak catalogue and atomic purchases (WAR-105).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::table::{Table, Value};
use cs_profile::{Profile, ProfileValue};
use cs_proto::{CloakBuy, CloakList, CloakOffer, EntityId, ServerMessage, WkcCode};
use cs_storage::{
    Character, StorageHandle,
    castles::{CastleCommit, CloakPurchase, MoneyChange},
    clans::Clan,
};

use crate::{clans::api::ClanService, content::ContentError};

use super::{Wars, data};

#[derive(Default)]
pub(super) struct Settings {
    rows: BTreeMap<u16, Price>,
    palette: BTreeSet<u32>,
    tint_min_tier: u8,
    tint_points: u64,
}

struct Price {
    money: u64,
    points: u64,
    min_tier: u8,
    max_grade: u8,
    owner_only: bool,
    listed: bool,
}

impl Settings {
    pub(super) fn load(
        profile: &Profile,
        tables: &BTreeMap<String, Arc<Table>>,
    ) -> Result<Self, ContentError> {
        let rows: BTreeMap<u16, Price> = tables
            .get("clan_cloak_prices")
            .iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                Some((
                    data::key(row)?,
                    Price {
                        money: data::uint(row, "price")?,
                        points: data::uint(row, "clan_points")?,
                        min_tier: data::uint(row, "min_tier")?,
                        max_grade: data::uint(row, "max_grade")?,
                        owner_only: row.get("owner_only") == Some(Value::Bool(true)),
                        listed: row.get("listed") != Some(Value::Bool(false)),
                    },
                ))
            })
            .collect();
        // WAR-106: Each component must fit the signed money and clan-points paths.
        if let Some((&cloak, _)) = rows
            .iter()
            .find(|(_, price)| i64::try_from(price.money).is_err() || i64::try_from(price.points).is_err())
        {
            return Err(ContentError::Profile(format!(
                "clan_cloak_prices: cloak {cloak} price or clan_points exceeds i64::MAX"
            )));
        }
        Ok(Self {
            rows,
            tint_min_tier: profile
                .int("cloaks.tint_min_tier")
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or_default(),
            tint_points: profile
                .int("cloaks.tint_points")
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or_default(),
            palette: profile
                .list("clans.cloak_palette")
                .unwrap_or_default()
                .iter()
                .filter_map(|v| {
                    let ProfileValue::Int(value) = v else { return None };
                    u32::try_from(*value).ok()
                })
                .collect(),
        })
    }

    pub(super) fn owner_only(&self, cloak: u16) -> bool {
        self.rows.get(&cloak).is_some_and(|row| row.owner_only)
    }
}

impl Price {
    fn eligible(&self, clan: &Clan, owns_castle: bool) -> Result<(), WkcCode> {
        if !self.listed || (self.owner_only && !owns_castle) {
            return Err(WkcCode::NotAllowed);
        }
        if clan.tier < self.min_tier
            || (clan.tier == self.min_tier && self.max_grade != 0 && clan.grade > self.max_grade)
        {
            return Err(WkcCode::Level);
        }
        Ok(())
    }
}

impl Wars {
    pub(crate) fn cloak_list(
        &self,
        character: &Character,
        clans: Option<&ClanService>,
        npc: EntityId,
    ) -> ServerMessage {
        let config = &self.data.cloaks;
        let mut list = CloakList {
            npc,
            cloaks: Vec::new(),
            tint_points: None,
        };
        if let Some(clan) = clans.and_then(|clans| clans.clan_for(character.id)) {
            let owns = clan.chief == character.id && self.owns_castle(character.world, clan.id);
            list.cloaks = config
                .rows
                .iter()
                .filter(|(_, row)| row.eligible(&clan, owns).is_ok())
                // WAR-106: Send the first 256 eligible IDs.
                .take(256)
                .map(|(&cloak, row)| CloakOffer {
                    cloak,
                    price: row.money,
                    clan_points: row.points,
                })
                .collect();
            list.tint_points = (clan.tier >= config.tint_min_tier).then_some(config.tint_points);
        }
        ServerMessage::CloakList(list)
    }

    pub(crate) async fn buy_cloak(
        &self,
        storage: &StorageHandle,
        clans: Option<&ClanService>,
        character: &Character,
        request: &CloakBuy,
    ) -> Result<Option<u64>, WkcCode> {
        let config = &self.data.cloaks;
        let clans = clans.ok_or(WkcCode::NotMember)?;
        let world = self.worlds.get(&character.world).ok_or(WkcCode::Unavailable)?;
        let _guard = world.castle_writer.lock().await;
        let owners: BTreeSet<_> = world
            .state()
            .castles
            .values()
            .filter_map(|row| row.owner)
            .collect();
        let (plan, purchase) = clans.reserve_cloak_purchase(character.id, |clan| {
            let price = config.rows.get(&request.cloak).ok_or(WkcCode::NotAllowed)?;
            price.eligible(clan, owners.contains(&clan.id))?;
            let tint = if request.colour == 0 {
                0
            } else {
                if clan.tier < config.tint_min_tier {
                    return Err(WkcCode::Level);
                }
                if request.colour > 0x00ff_ffff
                    || (!config.palette.is_empty() && !config.palette.contains(&request.colour))
                {
                    return Err(WkcCode::NotAllowed);
                }
                config.tint_points
            };
            let (money, points) = if request.cloak == clan.cloak {
                (0, 0)
            } else {
                (price.money, price.points)
            };
            if money > character.state.money {
                return Err(WkcCode::NotEnoughMoney);
            }
            let points = cloak_points(points, tint)?;
            if points > clan.points {
                return Err(WkcCode::NotEnoughPoints);
            }
            Ok(CloakPurchase {
                buyer: character.id,
                clan: clan.id,
                cloak: request.cloak,
                colour: request.colour,
                money,
                points,
                time: self.wall_time(),
            })
        })?;
        let balance = (purchase.money != 0).then(|| character.state.money - purchase.money);
        let commit = CastleCommit {
            world: character.world,
            clan: plan.change().cloned(),
            cloak: Some(purchase),
            money: balance.map(|money| MoneyChange {
                character: character.id,
                revision: character.state.item_revision,
                money,
                arrival: None,
            }),
            ..CastleCommit::default()
        };
        super::points::finish_award(storage.commit_castle(commit), Some((clans.clone(), plan)))
            .await
            .map_err(super::siege::storage_failed)?;
        Ok(balance)
    }

    fn owns_castle(&self, world: cs_storage::WorldId, clan: u32) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            world
                .state()
                .castles
                .values()
                .any(|castle| castle.owner == Some(clan))
        })
    }
}

fn cloak_points(price: u64, tint: u64) -> Result<u64, WkcCode> {
    // WAR-106: Refuse a design and tint whose total exceeds i64::MAX.
    price
        .checked_add(tint)
        .filter(|&sum| i64::try_from(sum).is_ok())
        .ok_or(WkcCode::Invalid)
}
