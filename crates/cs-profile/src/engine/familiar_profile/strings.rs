//! FAM-132 built-in strings and their named arguments.

use cs_formats::strings::ArgKind;

use crate::engine::hud::StringDescriptor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamiliarString {
    pub descriptor: StringDescriptor,
    pub default_english: &'static str,
}

macro_rules! strings {
    ($($id:literal, [$($arg:literal: $($kind:ident)|+),*], $english:literal;)*) => {
        pub const FAMILIAR_STRINGS: &[FamiliarString] = &[
            $(FamiliarString {
                descriptor: StringDescriptor {
                    id: $id,
                    placeholders: &[$($arg),*],
                    kinds: &[$(&[$(ArgKind::$kind),+]),*],
                    optional: true,
                },
                default_english: $english,
            },)*
        ];
    };
}

strings! {
    // FAM-011
    "fam.tooltip.name", ["name": Text], "Name: {name}";
    "fam.tooltip.level", ["level": Int], "Level: {level}";
    "fam.tooltip.progress", ["progress": Text], "Progress: {progress}";
    "fam.tooltip.satiety", ["satiety": Text], "Satiety: {satiety}";
    // FAM-024
    "fam.lines.hp_lost", ["value": Int], "Your familiar lost {value} health.";
    "fam.lines.hp_gained", ["value": Int], "Your familiar gained {value} health.";
    "fam.lines.mp_spent", ["value": Int], "Your familiar spent {value} mana.";
    "fam.lines.mp_gained", ["value": Int], "Your familiar gained {value} mana.";
    "fam.lines.hit", ["target": Text, "value": Int], "Your familiar hit {target} for {value}.";
    "fam.lines.healed", ["target": Text, "value": Int], "Your familiar healed {target} for {value}.";
    "fam.lines.experience", ["value": Int], "Your familiar gained {value} experience.";
    "fam.lines.experience_lost", ["value": Int], "Your familiar lost {value} experience.";
    // FAM-030, FAM-034, FAM-035 and FAM-050
    "fam.texts.none", [], "You have no summoned familiar.";
    "fam.lines.fed", ["value": Text], "Your familiar gained {value} satiety.";
    "fam.skills.auto", [], "Supports automatic casts";
    "fam.skills.no_auto", [], "Manual casts only";
    "skills.tooltip.no_mp", [], "No mana cost";
    "skills.tooltip.mp", ["value": Int], "Mana cost: {value}";
    "skills.tooltip.level", ["value": Int], "Required level: {value}";
    "fam.texts.not_familiar_skill", [], "This skill cannot be used by a familiar.";
    // FAM-056
    "fam.stance_lines.assist", [], "Your companion is assisting.";
    "fam.stance_lines.protect", [], "Your companion is protecting you.";
    "fam.stance_lines.loot", [], "Your companion is collecting loot.";
    "fam.stance_lines.hide", [], "Your companion is hiding.";
    "fam.stance_lines.guard", [], "Your companion is guarding.";
    "fam.stance_lines.hold", [], "Your companion is holding position.";
    "fam.stance_lines.watch", [], "Your companion is keeping watch.";
    "fam.stance_lines.formation", [], "Your companion is in formation.";
    "fam.stance_lines.rest", [], "Your companion is resting.";
    "fam.codes.ok", [], "Command accepted.";
    "fam.codes.none", [], "You have no companion to command.";
    "fam.codes.limit", [], "You cannot summon any more companions.";
    "fam.codes.too_far", [], "Your companion is too far away.";
    "fam.codes.not_allowed", [], "That companion command is not allowed.";
    "fam.codes.stance", [], "Your companion cannot use that stance.";
    "fam.codes.no_supply", [], "Your companion needs supplies to collect loot.";
    "fam.codes.dead", [], "You cannot command your companion while dead.";
    "fam.codes.busy", [], "Your companion is busy.";
    "fam.codes.hungry", [], "Your companion is hungry.";
    "fam.codes.no_target", [], "Select a valid target for your companion.";
    "fam.codes.other", [], "Your companion could not follow that command.";
    // FAM-070 and FAM-130
    "fam.stance_names.assist", [], "Assist";
    "fam.stance_names.protect", [], "Protect";
    "fam.stance_names.loot", [], "Loot";
    "fam.stance_names.hide", [], "Hide";
    "fam.stance_names.guard", [], "Guard";
    "fam.stance_names.hold", [], "Hold";
    "fam.stance_names.watch", [], "Watch";
    "fam.stance_names.formation", [], "Formation";
    "fam.stance_names.rest", [], "Rest";
    "fam.stance_names.unknown", [], "Unknown";
    "fam.commands.mode", ["stance": Text], "Mode: {stance}";
    "fam.commands.dismiss", [], "Dismiss";
}
