//! Capture replay hooks for party status and the quest menu (REF-020A). Each runs the zone's own
//! rule, which sends its normal messages.
//!
//! A war's provisions have no hook: no provisions state or message exists (specs/32 has none,
//! and no operator or GM command sets one; Q-171, Q-850).

use cs_proto::EntityId;
use cs_storage::{CharId, WorldId, ZoneId};

use super::{ReplayHookError, Server};
use crate::zone::{ZoneError, replay_state::StateAction};

impl Server {
    /// Turns status layer `kind` (specs/47 SKS-070, the `PartyStatus.kind` of specs/48 NQS-065)
    /// of the character `member` on or off, so that the member gets its own `StatusUpdate` and,
    /// when it is in a party, the other members the normal `PartyStatus { member, kind, on }`.
    /// A character without a party may be named (Q-1749 (3)): it gets only its own update.
    ///
    /// On applies an untimed harmful instance, with no mods and no caster, of the lowest-id
    /// status whose `layer` is `kind`, through the zone's status code and that status's enemy
    /// `repeat` policy; off ends every harmful instance of a status with that layer (as a cure
    /// does). A layer already in the asked state is left alone and sends nothing.
    ///
    /// Returns true when the layer changed, and false for a no-op that sent nothing (the layer
    /// already in the asked state, or on only through beneficial instances, which off leaves),
    /// so that the replay can note a skipped step (Q-1749 (4)).
    ///
    /// Errors: [`ReplayHookErrorKind::NoEntity`](super::ReplayHookErrorKind::NoEntity) when the
    /// member is not in this zone or is dead; `Refused` for kind 0, a kind no status carries, or
    /// an instance the status policy refuses; `ZoneUnavailable` for an unknown or closed zone.
    pub async fn set_party_status_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        member: CharId,
        kind: u8,
        on: bool,
    ) -> Result<bool, ReplayHookError> {
        self.replay_state(
            world,
            zone,
            StateAction::PartyStatus {
                member,
                layer: kind,
                on,
            },
        )
        .await
    }

    /// Sends `character` the quest list the server's own quest-menu rule (specs/48 NQS-005)
    /// builds for the NPC template `greeting`: its relevant quests, `quest_text`,
    /// `dialogue_title` and `more`, as `NpcQuestList`.
    ///
    /// With `npc`, a live NPC of template `greeting` in the zone, this is NQS-005 at that NPC:
    /// it opens the NPC session, and a single relevant quest without `more` is shown directly as
    /// its dialogue. With `None` the list is NPC-less: addressed to NPC 0 (none), it opens no
    /// session and is sent even for a single quest; a choice from it is ignored (NQS-006).
    ///
    /// Errors: `NoEntity` when the character is not in this zone or is dead, or `npc` is not a
    /// live NPC here; `Refused` for an unknown template, an NPC of another template, or no
    /// relevant quest; `ZoneUnavailable` for an unknown or closed zone.
    pub async fn quest_menu_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        greeting: u32,
        npc: Option<EntityId>,
    ) -> Result<(), ReplayHookError> {
        self.replay_state(
            world,
            zone,
            StateAction::QuestMenu {
                character,
                greeting,
                npc,
            },
        )
        .await
        .map(|_| ())
    }

    async fn replay_state(
        &self,
        world: WorldId,
        zone: ZoneId,
        action: StateAction,
    ) -> Result<bool, ReplayHookError> {
        let zone = self
            .simulation
            .as_ref()
            .and_then(|simulation| simulation.zone(world, zone))
            .ok_or(ZoneError::Closed)?;
        Ok(zone.replay_state(action).await?)
    }
}
