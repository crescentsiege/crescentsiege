//! Effective rules sent to a player on zone entry or when the rules change (WAR-023).

use std::{fmt, sync::Arc};

use cs_formats::table::{Table, Value};
use cs_proto::{EntityId, ServerMessage, ZoneRules};
use cs_storage::{CharId, Character, WorldId, ZoneId};

/// A snapshot of the recipient at the point the zone worker evaluates the rules.
#[derive(Clone, Copy, Debug)]
pub struct PlayerView {
    pub character: CharId,
    pub entity: EntityId,
    pub world: WorldId,
    pub nation: u8,
    pub level: u16,
    pub position: [f32; 3],
}

impl PlayerView {
    pub(super) fn new(character: &Character, entity: EntityId) -> Self {
        Self {
            character: character.id,
            entity,
            world: character.world,
            nation: character.nation,
            level: character.state.level,
            position: character.state.position,
        }
    }
}

/// The effective `ZoneRules` fields for one player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZoneRulesValues {
    /// `None` selects the built-in hostility row.
    pub hostility: Option<u8>,
    pub trade_other_nations: bool,
    pub talk_other_nations: bool,
    /// Current shop tax, from 0 to 100. Out-of-range values are sent as zero.
    pub tax_percent: u8,
    /// Bits 0–15 are reserved. `zone_flags` supplies bits 16–31 (WAR-120).
    pub flags: u32,
}

/// Supplies effective rules to the simulation. A war provider can layer its
/// overrides over [`DefaultZoneRulesProvider`] and publish state changes before
/// calling the simulation's change notifications.
pub trait ZoneRulesProvider: Send + Sync {
    /// Runs synchronously on a zone worker, including during admission. Read
    /// current state without blocking on zone workers or performing I/O.
    fn rules(&self, zone: ZoneId, player: &PlayerView) -> ZoneRulesValues;
}

impl fmt::Debug for dyn ZoneRulesProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ZoneRulesProvider")
            .finish_non_exhaustive()
    }
}

/// Uses the zone's own `zones` row. Ruler and castle taxation and the
/// `zone_flags` rule are supplied by M12, so tax and flags default to zero.
#[derive(Debug)]
pub struct DefaultZoneRulesProvider {
    zones: Arc<Table>,
}

impl DefaultZoneRulesProvider {
    /// `zones` is the validated `zones` table from the release.
    pub fn new(zones: Arc<Table>) -> Self {
        Self { zones }
    }
}

impl ZoneRulesProvider for DefaultZoneRulesProvider {
    fn rules(&self, zone: ZoneId, _player: &PlayerView) -> ZoneRulesValues {
        let Some(row) = self.zones.get(u32::from(zone)) else {
            return ZoneRulesValues::default();
        };
        let hostility = match row.get("hostility") {
            Some(Value::UInt(value)) => u8::try_from(value).ok(),
            _ => None,
        };
        ZoneRulesValues {
            hostility,
            trade_other_nations: matches!(row.get("trade_other_nations"), Some(Value::Bool(true))),
            talk_other_nations: matches!(row.get("talk_other_nations"), Some(Value::Bool(true))),
            ..ZoneRulesValues::default()
        }
    }
}

pub(super) fn message(provider: &dyn ZoneRulesProvider, zone: ZoneId, player: &PlayerView) -> ServerMessage {
    let rules = provider.rules(zone, player);
    ServerMessage::ZoneRules(ZoneRules {
        zone,
        hostility: rules.hostility,
        trade_other_nations: rules.trade_other_nations,
        talk_other_nations: rules.talk_other_nations,
        tax_percent: if rules.tax_percent <= 100 {
            rules.tax_percent
        } else {
            0
        },
        flags: rules.flags,
    })
}
