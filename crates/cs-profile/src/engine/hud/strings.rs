//! Fixed string IDs and their named arguments (HUD-199, STR-004, STR-010), with the kinds of value each name carries
//! (STR-005A, Q-2628).

use cs_formats::strings::{ArgKind, Catalog, Resolved};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringDescriptor {
    pub id: &'static str,
    pub placeholders: &'static [&'static str],
    /// STR-005A (Q-2628): the kinds of value the client gives each of `placeholders`, in the same order; more than
    /// one where it fills the name in more than one way.
    pub kinds: &'static [&'static [ArgKind]],
    pub optional: bool,
}

impl StringDescriptor {
    /// The kinds of value the client gives the argument `name`, or `None` for a name the string does not declare.
    pub fn kinds_of(&self, name: &str) -> Option<&'static [ArgKind]> {
        let index = self.placeholders.iter().position(|declared| *declared == name)?;
        self.kinds.get(index).copied()
    }
}

macro_rules! strings {
    ($($variant:ident, $id:literal, [$($arg:literal: $($kind:ident)|+),*], $optional:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum HudString { $($variant,)* }

        impl HudString {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub const fn descriptor(self) -> StringDescriptor {
                match self {
                    $(Self::$variant => StringDescriptor {
                        id: $id,
                        placeholders: &[$($arg),*],
                        kinds: &[$(&[$(ArgKind::$kind),+]),*],
                        optional: $optional,
                    },)*
                }
            }
        }
    }
}

strings! {
    VitalsValue, "hud.vitals.value", ["cur": Int, "max": Int], false;
    HpLostFrom, "hud.vitals.hp_lost_from", ["name": Text, "amount": Int], false;
    HpLost, "hud.vitals.hp_lost", ["amount": Int], false;
    HpGained, "hud.vitals.hp_gained", ["amount": Int], false;
    MpUsed, "hud.vitals.mp_used", ["amount": Int], false;
    MpGained, "hud.vitals.mp_gained", ["amount": Int], false;
    ExpValue, "hud.exp.value", ["percent": Number], false;
    ExpGained, "hud.exp.gained", ["amount": Int], false;
    ExpLost, "hud.exp.lost", ["amount": Int], false;
    ExpBonus, "hud.exp.bonus", ["times": Int], false;
    MoneyBonus, "hud.money.bonus", ["times": Int], false;
    Coordinates, "hud.coords.text", ["x": Int, "z": Int], false;
    MailTooltip, "hud.mail.tooltip", [], false;
    BuffMinutes, "hud.buffs.minutes", ["name": Text, "minutes": Int], false;
    BuffSeconds, "hud.buffs.seconds", ["name": Text, "seconds": Int], false;
    BuffNoContinuance, "hud.buffs.no_continuance", [], false;
    BuffHasContinuance, "hud.buffs.has_continuance", [], false;
    BuffExtended, "hud.buffs.extended", ["name": Text], false;
    NoTarget, "hud.target.none", [], false;
    TargetDamaged, "hud.target.damaged", ["name": Text, "amount": Int], false;
    TargetHealed, "hud.target.healed", ["name": Text, "amount": Int], false;
    GmLevel, "hud.plate.gm_level", ["level": Int], false;
    GmNpc, "hud.plate.gm_npc", ["id": Int, "type": Int], false;
    Report, "hud.plate.report", [], false;
    NpcTitle, "hud.plate.npc_title", ["title": Text], false;
    Missed, "hud.combat.missed", ["name": Text], false;
    LogoutCancelled, "hud.combat.logout_cancelled", [], false;
    CastFailed, "hud.combat.cast_failed", [], false;
    ChatLine, "hud.chat.line", ["name": Text, "text": Text], false;
    ChatHidden, "hud.chat.hidden", [], false;
    WhisperTooltip, "hud.chat.whisper_tooltip", [], false;
    NoSuchPlayer, "hud.chat.no_such_player", ["name": Text], false;
    WhisperBlocked, "hud.chat.whisper_blocked", ["name": Text], false;
    Location, "hud.cmd.location", ["x": Int, "z": Int], false;
    CommandUnavailable, "hud.cmd.unavailable", [], true;
    KilledBy, "hud.death.killed_by", ["name": Text, "id": Int], false;
    RespawnPrompt, "hud.death.respawn_prompt", [], false;
    ResurrectionTown, "hud.death.res_town", [], false;
    ResurrectionItem, "hud.death.res_item", ["item": Text], false;
    ResurrectionRefused, "hud.death.res_refused", [], false;
    NoticeTipHeading, "hud.notice.tip_heading", [], false;
}

impl HudString {
    pub const fn id(self) -> &'static str {
        self.descriptor().id
    }

    /// Resolve with STR-004 language fallback. An undefined optional string has no display text.
    pub fn resolve<'a>(
        self,
        profile: &crate::Profile,
        catalog: &'a Catalog,
        language: &str,
    ) -> Option<Resolved<'a>> {
        let spec = self.descriptor();
        if spec.optional {
            let default = super::super::fonts::default_language(profile).to_ascii_lowercase();
            let requested = language.to_ascii_lowercase();
            catalog
                .get(&requested, spec.id)
                .or_else(|| catalog.get(&default, spec.id))
        } else {
            Some(catalog.resolve(language, spec.id))
        }
    }
}
