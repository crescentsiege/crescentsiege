//! Fixed string IDs and their named arguments (HUD-199, STR-004, STR-010).

use cs_formats::strings::{Catalog, Resolved};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StringDescriptor {
    pub id: &'static str,
    pub placeholders: &'static [&'static str],
    pub optional: bool,
}

macro_rules! strings {
    ($($variant:ident, $id:literal, [$($arg:literal),*], $optional:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum HudString { $($variant,)* }

        impl HudString {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub const fn descriptor(self) -> StringDescriptor {
                match self {
                    $(Self::$variant => StringDescriptor { id: $id, placeholders: &[$($arg),*], optional: $optional },)*
                }
            }
        }
    }
}

strings! {
    VitalsValue, "hud.vitals.value", ["cur", "max"], false;
    HpLostFrom, "hud.vitals.hp_lost_from", ["name", "amount"], false;
    HpLost, "hud.vitals.hp_lost", ["amount"], false;
    HpGained, "hud.vitals.hp_gained", ["amount"], false;
    MpUsed, "hud.vitals.mp_used", ["amount"], false;
    MpGained, "hud.vitals.mp_gained", ["amount"], false;
    ExpValue, "hud.exp.value", ["percent"], false;
    ExpGained, "hud.exp.gained", ["amount"], false;
    ExpLost, "hud.exp.lost", ["amount"], false;
    ExpBonus, "hud.exp.bonus", ["times"], false;
    MoneyBonus, "hud.money.bonus", ["times"], false;
    Coordinates, "hud.coords.text", ["x", "z"], false;
    MailTooltip, "hud.mail.tooltip", [], false;
    BuffMinutes, "hud.buffs.minutes", ["name", "minutes"], false;
    BuffSeconds, "hud.buffs.seconds", ["name", "seconds"], false;
    BuffNoContinuance, "hud.buffs.no_continuance", [], false;
    BuffHasContinuance, "hud.buffs.has_continuance", [], false;
    BuffExtended, "hud.buffs.extended", ["name"], false;
    NoTarget, "hud.target.none", [], false;
    TargetDamaged, "hud.target.damaged", ["name", "amount"], false;
    TargetHealed, "hud.target.healed", ["name", "amount"], false;
    GmLevel, "hud.plate.gm_level", ["level"], false;
    GmNpc, "hud.plate.gm_npc", ["id", "type"], false;
    Report, "hud.plate.report", [], false;
    NpcTitle, "hud.plate.npc_title", ["title"], false;
    Missed, "hud.combat.missed", ["name"], false;
    LogoutCancelled, "hud.combat.logout_cancelled", [], false;
    CastFailed, "hud.combat.cast_failed", [], false;
    ChatLine, "hud.chat.line", ["name", "text"], false;
    ChatHidden, "hud.chat.hidden", [], false;
    WhisperTooltip, "hud.chat.whisper_tooltip", [], false;
    NoSuchPlayer, "hud.chat.no_such_player", ["name"], false;
    WhisperBlocked, "hud.chat.whisper_blocked", ["name"], false;
    Location, "hud.cmd.location", ["x", "z"], false;
    CommandUnavailable, "hud.cmd.unavailable", [], true;
    KilledBy, "hud.death.killed_by", ["name", "id"], false;
    RespawnPrompt, "hud.death.respawn_prompt", [], false;
    ResurrectionTown, "hud.death.res_town", [], false;
    ResurrectionItem, "hud.death.res_item", ["item"], false;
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
