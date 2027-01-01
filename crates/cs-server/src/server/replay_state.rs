//! Capture replay hooks for party status, the quest menu, the fortune and the form chooser
//! (REF-020A). Each runs the zone's own rule, which sends its normal messages. A start's
//! `clear_spawns` removes spawn rows' NPCs (Q-2645).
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

    /// Sends `character` a quest list through the server's own quest-menu rule (specs/48
    /// NQS-005), as `NpcQuestList`.
    ///
    /// With `npc`, a live NPC of template `greeting` in the zone, this is NQS-005 at that NPC:
    /// that NPC's relevant quests, `quest_text`, `dialogue_title` and `more`; it opens the NPC
    /// session, and a single relevant quest without `more` is shown directly as its dialogue.
    /// With `None` it is the list the legacy client builds for no particular NPC (REF-020A,
    /// Q-1760, Q-1828): one entry per `giver` entry of a quest whose `nations` and `classes` fit
    /// the character, in `list_order` then quest id then entry order (Q-1833), repeats not merged, for each quest that
    /// is not `done` and has a record or meets `level_min` (with `experience_min` at that level);
    /// at most 64 entries, those past 32 in `NpcQuestList.extra`. Its text is `text` (a string
    /// key) when given, else `greeting`'s `quest_text` (NQS-001); no title, no `more`. Addressed
    /// to NPC 0 (none), it opens no session and is sent even for a single entry; a choice from it
    /// is ignored (NQS-006: no NPC session). `text` is unused at an NPC.
    ///
    /// Errors: `NoEntity` when the character is not in this zone or is dead, or `npc` is not a
    /// live NPC here; `Refused` for an unknown template, an NPC of another template, or an empty
    /// list (no relevant quest at that NPC, or with `None` no entry); `ZoneUnavailable` for an
    /// unknown or closed zone.
    pub async fn quest_menu_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        greeting: u32,
        npc: Option<EntityId>,
        text: Option<String>,
    ) -> Result<(), ReplayHookError> {
        self.replay_state(
            world,
            zone,
            StateAction::QuestMenu {
                character,
                greeting,
                npc,
                text,
            },
        )
        .await
        .map(|_| ())
    }

    /// Opens a fortune for `character` with no NPC through the server's own opening (specs/4E
    /// IXS-011, as an event's `open` action of window `fortune` does; REF-020A, Q-2187): the
    /// opening checks (`fortune.enabled`, alive, not trading, `fortune_allowed` and
    /// `fortune.per_day`), then a session that replaces any open fortune and is sent as
    /// `FortuneOpen { npc: None, token, cards }`; the server holds its token, so the character's
    /// `FortuneDraw` and `FortuneAccept` on it are answered as at an NPC.
    ///
    /// Errors: `NoEntity` when the character is not in this zone or is dead; `Refused` with the
    /// opening's item code (`unavailable` with the fortune off, `trading`, `not_allowed` past the
    /// day's limit); `ZoneUnavailable` for an unknown or closed zone.
    pub async fn open_fortune_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
    ) -> Result<(), ReplayHookError> {
        self.replay_state(world, zone, StateAction::Fortune { character })
            .await
            .map(|_| ())
    }

    /// Opens `skill`'s form chooser for `character` through the server's own opening (specs/4E
    /// IXS-001, IXS-002; REF-020A, Q-2187): as the skill's landing does, one `open_form_choice`
    /// per `choice` effect of the skill with its `choice_list`, in effect order, so the session
    /// holds the list's rows that `form_choice_allowed` allows and is sent as `FormChoiceOpen`;
    /// the server holds its token and rows, so the character's `FormChoose` on it is answered as
    /// after a cast. Nothing is cast and no cost is paid.
    ///
    /// Errors: `NoEntity` when the character is not in this zone or is dead; `Refused` when the
    /// skill has no `choice` effect with a list (an unknown skill included); `ZoneUnavailable`
    /// for an unknown or closed zone.
    pub async fn form_choice_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        character: CharId,
        skill: u32,
    ) -> Result<(), ReplayHookError> {
        self.replay_state(world, zone, StateAction::FormChoice { character, skill })
            .await
            .map(|_| ())
    }

    /// Q-2645 (REF-020A `clear_spawns`): removes from `zone` every NPC its spawn table placed from
    /// the spawn rows `rows` (indexes into the zone server file's spawn list), alive or dead: no
    /// death, reward, corpse or respawn follows, so those rows create nothing more until the zone
    /// restarts. Viewers get each removal as a despawn of one that left; the replay calls it before
    /// anyone enters, so no one sees them. Returns true when an NPC was removed.
    ///
    /// Errors: `ZoneUnavailable` for an unknown or closed zone.
    pub async fn clear_zone_spawns_for_test(
        &self,
        world: WorldId,
        zone: ZoneId,
        rows: Vec<usize>,
    ) -> Result<bool, ReplayHookError> {
        self.replay_state(world, zone, StateAction::ClearSpawns { rows })
            .await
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
