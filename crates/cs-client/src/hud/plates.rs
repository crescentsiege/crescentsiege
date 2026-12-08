//! Name plate eligibility, text and anchors (HUD-070 to HUD-081).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    strings::format::Value,
    table::{Table, Value as Column},
};
use cs_profile::{
    Profile,
    engine::{
        hud::{
            self, Alias, ColourRuleUse, ColourRules, HudSettings, HudString, NeutralType, PlateCategory,
            Relation, RelationUse, TextStyle, TextStyleRole,
        },
        looks::LOOKS,
        npcs::NPC_TEMPLATES,
        zone::ZONES,
    },
};
use cs_render::hud::world_text::{Label, Line, View};
use cs_world::{
    entities::{Entity, EntityStore, Kind, Life, SocialClan},
    movement::Vec3,
};

use super::{
    Text,
    balloons::Balloons,
    rules::{self, Subject},
};
use crate::{
    m11::clan,
    session::messages::{EntityKind, ServerMessage, state_bits},
};

#[derive(Debug)]
struct Band {
    load: f32,
    unload_from: f32,
    unload_to: Option<f32>,
}

impl Band {
    fn loaded(&self, distance: f32, loaded: bool) -> bool {
        distance <= self.load
            || (loaded && !(distance > self.unload_from && self.unload_to.is_none_or(|end| distance <= end)))
    }
}

#[derive(Debug)]
pub(super) struct Plates {
    loaded: BTreeSet<(u32, u64)>,
    pub(super) friends: BTreeSet<String>,
    pub(super) blocked: BTreeSet<String>,
    marks: clan::Marks,
    clan_style: TextStyle,
    player: Band,
    npc: Band,
    player_colours: ColourRules,
    npc_colours: ColourRules,
    aliases: Vec<Alias>,
    ranked: Vec<String>,
    hide_social_zones: Vec<u16>,
    title_types: Vec<u8>,
    neutral_nations: Vec<u8>,
    neutral_types: Vec<NeutralType>,
    dead_players: bool,
    name_style: TextStyle,
    info_style: TextStyle,
    npc_title_style: TextStyle,
    title_style: TextStyle,
    report_style: TextStyle,
    names_exempt: Vec<String>,
    names_keep: Vec<String>,
}

impl Plates {
    pub(super) fn new(profile: &Profile, settings: &HudSettings) -> Self {
        Self {
            loaded: BTreeSet::new(),
            friends: BTreeSet::new(),
            blocked: BTreeSet::new(),
            marks: clan::Marks::default(),
            clan_style: TextStyleRole::PlateClan.style(profile),
            player: Band {
                load: settings.plate_player_load,
                unload_from: settings.plate_player_unload_from,
                unload_to: hud::plate_unload_to(profile, PlateCategory::Player),
            },
            npc: Band {
                load: settings.plate_npc_load,
                unload_from: settings.plate_npc_unload_from,
                unload_to: hud::plate_unload_to(profile, PlateCategory::Npc),
            },
            player_colours: ColourRuleUse::PlayerPlate.colours(profile),
            npc_colours: ColourRuleUse::NpcPlate.colours(profile),
            aliases: hud::aliases(profile),
            hide_social_zones: hud::plate_hide_social_zones(profile),
            ranked: hud::plate_ranked(profile),
            title_types: hud::plate_npc_title_types(profile),
            neutral_nations: hud::neutral_nations(profile),
            neutral_types: hud::neutral_types(profile),
            dead_players: settings.plate_dead_players,
            name_style: TextStyleRole::PlateName.style(profile),
            info_style: TextStyleRole::PlateInfo.style(profile),
            npc_title_style: TextStyleRole::NpcTitle.style(profile),
            title_style: TextStyleRole::PlateTitle.style(profile),
            report_style: TextStyleRole::PlateReport.style(profile),
            names_exempt: hud::names_exempt(profile),
            names_keep: hud::names_keep(profile),
        }
    }

    pub(super) fn observe_social(&mut self, message: &ServerMessage) {
        self.marks.observe(message);
    }

    pub(super) fn social_mark(&self, entity: &Entity, own: &Entity, name: &str) -> bool {
        mark(entity, own, name) || self.marks.test(entity, name)
    }

    pub(super) fn colour_mark(
        &self,
        scene: PlateMarks<'_>,
        entity: &Entity,
        own: &Entity,
        name: &str,
    ) -> bool {
        match name {
            "party" => scene.party.contains(&entity.id),
            "friend" => self
                .friends
                .contains(cs_formats::strings::player::fold_case(&entity.name).as_ref()),
            "blocked" => self
                .blocked
                .contains(cs_formats::strings::player::fold_case(&entity.name).as_ref()),
            _ => scene.matches_mark(entity, own, name) || self.marks.test(entity, name),
        }
    }

    pub(super) fn clear(&mut self) {
        self.loaded.clear();
    }

    pub(super) fn advance(
        &mut self,
        entities: &EntityStore,
        tables: &BTreeMap<String, Table>,
        party: &[u32],
    ) {
        let Some(own) = entities.own_entity() else {
            self.clear();
            return;
        };
        self.loaded.retain(|&(id, generation)| {
            entities
                .get(id)
                .is_some_and(|entity| entity.generation == generation && eligible(entity, self.dead_players))
        });
        for entity in characters(entities).filter(|entity| eligible(entity, self.dead_players)) {
            let key = (entity.id, entity.generation);
            let band = if entity.kind == Kind::Player {
                &self.player
            } else {
                &self.npc
            };
            let distance = position(entity).distance(position(own));
            let always = entity.id == own.id
                || name_always(entity, tables)
                || party.contains(&entity.id)
                || ["clan_duty:100", "clan_duty:1", "clan_battle_opponent", "own_clan"]
                    .into_iter()
                    .any(|name| self.social_mark(entity, own, name));
            if always || band.loaded(distance, self.loaded.contains(&key)) {
                self.loaded.insert(key);
            } else {
                self.loaded.remove(&key);
            }
        }
    }

    pub(super) fn alias(&self, text: Text<'_>, context: AliasContext) -> Option<String> {
        if context.gm || context.enemy_nation == context.own_nation {
            return None;
        }
        let nation = usize::from(context.enemy_nation.checked_sub(1)?);
        self.aliases
            .iter()
            .find(|row| row.zones.contains(&context.zone))
            .and_then(|row| row.names.get(nation))
            .map(|id| text.format(id, &[]))
    }

    pub(super) fn labels(&self, frame: PlateFrame<'_>, balloons: &Balloons) -> Vec<Label> {
        let Some(own) = frame.marks.entities.own_entity() else {
            return Vec::new();
        };
        let zone = frame
            .tables
            .get(ZONES)
            .and_then(|table| table.get(u32::from(frame.zone)));
        let player_limit = match zone.and_then(|row| row.get("name_distance")) {
            Some(Column::F32(value)) => value,
            _ => 0.0,
        };
        let ranked_unlimited = matches!(
            zone.and_then(|row| row.get("name_ranked_unlimited")),
            Some(Column::Bool(true))
        );

        characters(frame.marks.entities)
            .filter_map(|entity| {
                if !eligible(entity, self.dead_players)
                    || entity.unseen_enemy()
                    || frame.trade_partner.is_some_and(|partner| partner != entity.id)
                {
                    return None;
                }
                let local = entity.id == own.id;
                let player = entity.kind == Kind::Player;
                let (position, sitting_root) = (frame.pose)(entity)?;
                let anchor = head(entity, position, frame.settings.plate_head_raise, sitting_root);
                let mut lines: Vec<_> = balloons.line(entity, frame.now).into_iter().collect();
                let name_line = lines.len();
                let mut name_symbols = Vec::new();
                let mut name_decoration = None;
                let kind = if local {
                    "self"
                } else if player {
                    "player"
                } else {
                    "npc"
                };
                let show_plate = frame.names
                    || frame.trade_partner == Some(entity.id)
                    || self.names_exempt.iter().any(|entry| entry == kind)
                    || (!local
                        && player
                        && self
                            .names_keep
                            .iter()
                            .any(|name| self.colour_mark(frame.marks, entity, own, name)))
                    || (frame.settings.names_balloon_plate && !lines.is_empty());
                if show_plate
                    && self.loaded.contains(&(entity.id, entity.generation))
                    && !(frame.minimap && player && entity.nation != own.nation && entity.sitting())
                {
                    let limit = if name_always(entity, frame.tables)
                        || (player
                            && ranked_unlimited
                            && self.ranked.iter().any(|name| {
                                frame.marks.matches_mark(entity, own, name) || self.marks.test(entity, name)
                            })) {
                        0.0
                    } else if player {
                        player_limit
                    } else {
                        frame.settings.plate_npc_distance
                    };
                    if limit == 0.0 || position.distance(frame.view.eye()) <= limit {
                        let hide_social = player
                            && entity.nation != own.nation
                            && frame.gm_level == 0
                            && (entity.state | own.state) & state_bits::GM == 0
                            && self.hide_social_zones.contains(&frame.zone);
                        if let Some(name) = self.name_line(frame.name_frame(), own, entity) {
                            let colour = name.colour;
                            if !name.text.is_empty() {
                                lines.push(name);
                                if player && !hide_social {
                                    use cs_render::hud::world_text::NameDecoration;
                                    name_decoration = if mark(entity, own, "clan_duty:100") {
                                        Some((name_line, NameDecoration::Box))
                                    } else if mark(entity, own, "clan_duty:1") {
                                        Some((name_line, NameDecoration::Underline))
                                    } else {
                                        None
                                    };
                                    name_symbols = clan::plate_symbols(
                                        frame.text.profile,
                                        frame.tables,
                                        entity,
                                        name_line,
                                        frame.settings.plate_symbol_offset,
                                        mark(entity, own, "party_leader"),
                                        frame.symbol,
                                    );
                                }
                            }
                            if !hide_social {
                                self.extra_lines(&frame, own, entity, colour, &mut lines);
                            }
                        }
                    }
                }
                (!lines.is_empty()).then_some(Label {
                    entity: entity.id,
                    position,
                    anchor,
                    lines,
                    gap: frame.settings.plate_gap,
                    name_symbols,
                    name_decoration,
                })
            })
            .collect()
    }

    pub(super) fn name_line(&self, frame: NameFrame<'_>, own: &Entity, entity: &Entity) -> Option<Line> {
        let kind = match entity.kind {
            Kind::Player => EntityKind::Player,
            Kind::Npc => EntityKind::Npc,
            Kind::Monster => EntityKind::Monster,
            Kind::Item => return None,
        };
        let subject = Subject {
            local: entity.id == own.id,
            kind,
            nation: entity.nation,
            npc_type: npc_type(entity, frame.tables).unwrap_or_default(),
        };
        let relation = rules::relation(
            subject,
            own.nation,
            frame.zone,
            RelationUse::Name,
            &self.neutral_nations,
            &self.neutral_types,
        )?;
        let player = entity.kind == Kind::Player;
        let colours = if player {
            &self.player_colours
        } else {
            &self.npc_colours
        };
        let rules::Appearance { colour, hidden, .. } =
            rules::appearance(colours, relation, kind, own.nation, |name| {
                self.colour_mark(frame.marks, entity, own, name)
            });
        if hidden {
            return None;
        }
        let gm_view = frame.gm_level >= frame.gm_threshold;
        let name = frame.text.entity_name(entity, frame.tables.get(NPC_TEMPLATES));
        let mut name = if relation == Relation::PlayerEnemy {
            self.alias(
                frame.text,
                AliasContext {
                    zone: frame.zone,
                    own_nation: own.nation,
                    enemy_nation: entity.nation,
                    gm: frame.gm_level > 0 || (entity.state | own.state) & state_bits::GM != 0,
                },
            )
            .unwrap_or_else(|| name.into_owned())
        } else {
            name.into_owned()
        };
        if gm_view && !name.is_empty() {
            name.push_str(
                &frame
                    .text
                    .hud(HudString::GmLevel, &[("level", uint(entity.level))]),
            );
        }
        Some(line(name, &self.name_style, colour))
    }

    fn extra_lines(
        &self,
        frame: &PlateFrame<'_>,
        own: &Entity,
        entity: &Entity,
        colour: u32,
        lines: &mut Vec<Line>,
    ) {
        let player = entity.kind == Kind::Player;
        if let Some(owner) = entity
            .companion
            .and_then(|companion| frame.marks.entities.get(companion.owner))
            && let Some(id) = frame.text.profile.str("fam.entity.owner_line")
        {
            let owner = frame.text.entity_name(owner, frame.tables.get(NPC_TEMPLATES));
            lines.push(line(
                frame.text.format(id, &[("owner", Value::Text(&owner))]),
                &self.name_style,
                colour,
            ));
        }
        if player
            && let Some(title) = frame.merchants.title(entity.id)
            && let Some(style) = crate::m13::stall_display::merchant_plate_style(
                frame.text.profile,
                &TextStyle {
                    colour,
                    ..self.name_style.clone()
                },
            )
        {
            lines.push(line(title.into(), &style, style.colour));
        }
        if player && let Some(title) = crate::m12::standing::title(frame.text, entity) {
            lines.push(line(title, &self.title_style, self.title_style.colour));
        }
        if player
            && let Some(clan) = entity.social.as_ref().and_then(|tag| tag.clan.as_ref())
            && clan.id != 0
            && !clan.name.is_empty()
            && clan.tier >= frame.settings.plate_clan_min_grade
            && (clan.symbol > 0 || !frame.text.profile.bool("clans.line_needs_symbol").unwrap_or(true))
        {
            let colour = if entity.id == own.id {
                0xff00ff00
            } else if self.social_mark(entity, own, "clan_battle_opponent") {
                0xffff00ff
            } else if mark(entity, own, "own_clan") {
                0xff00ff00
            } else {
                0xffff0000
            };
            lines.push(line(clan.name.clone(), &self.clan_style, colour));
        }
        if player && let Some(text) = (frame.recruit_sign)(entity) {
            let colour = frame
                .text
                .profile
                .int("nqp.party.sign_colour")
                .unwrap_or(0xff00ff00) as u32;
            lines.push(line(text, &self.info_style, colour));
        }
        if player && crate::m12::standing::reported(entity) {
            let report = frame.text.hud(HudString::Report, &[]);
            if !report.is_empty() {
                lines.push(line(report, &self.report_style, self.report_style.colour));
            }
        }
        if !player {
            let npc_type = npc_type(entity, frame.tables).unwrap_or_default();
            if frame.gm_level >= frame.settings.gm_level {
                let info = frame.text.hud(
                    HudString::GmNpc,
                    &[("id", uint(entity.id)), ("type", uint(npc_type))],
                );
                lines.push(line(info, &self.info_style, 0xff00ff00));
            }
            if (self.title_types.is_empty() || self.title_types.contains(&npc_type))
                && let Some(Column::Text(title)) =
                    template(entity, frame.tables).and_then(|row| row.get("title"))
                && !title.is_empty()
            {
                let title = frame.text.hud(
                    HudString::NpcTitle,
                    &[("title", Value::Text(&frame.text.format(title, &[])))],
                );
                lines.push(line(title, &self.npc_title_style, colour));
            }
        }
    }
}

pub(crate) type PlatePose = (Vec3, Option<f32>);

pub(crate) struct PartyPlate<'a> {
    pub members: &'a [u32],
    pub recruit_sign: &'a dyn Fn(&Entity) -> Option<String>,
}

pub(super) struct PlateFrame<'a> {
    pub merchants: &'a crate::m13::Merchants,
    pub marks: PlateMarks<'a>,
    pub tables: &'a BTreeMap<String, Table>,
    pub text: Text<'a>,
    pub settings: &'a HudSettings,
    pub view: View,
    pub zone: u16,
    pub gm_level: u8,
    pub names: bool,
    pub trade_partner: Option<u32>,
    pub minimap: bool,
    pub now: f64,
    pub recruit_sign: &'a dyn Fn(&Entity) -> Option<String>,
    pub symbol: &'a dyn Fn(u32, u16) -> Option<String>,
    pub pose: &'a mut dyn FnMut(&Entity) -> Option<PlatePose>,
}

impl<'a> PlateFrame<'a> {
    fn name_frame(&self) -> NameFrame<'a> {
        NameFrame {
            marks: self.marks,
            tables: self.tables,
            text: self.text,
            zone: self.zone,
            gm_level: self.gm_level,
            gm_threshold: self.settings.gm_level,
        }
    }
}

pub(super) struct NameFrame<'a> {
    pub marks: PlateMarks<'a>,
    pub tables: &'a BTreeMap<String, Table>,
    pub text: Text<'a>,
    pub zone: u16,
    pub gm_level: u8,
    pub gm_threshold: u8,
}

#[derive(Clone, Copy)]
pub(crate) struct PlateMarks<'a> {
    pub entities: &'a EntityStore,
    pub hostility: crate::world::hostility::Hostility<'a>,
    pub event_player: Option<u32>,
    pub party: &'a [u32],
}

impl PlateMarks<'_> {
    fn matches_mark(&self, entity: &Entity, own: &Entity, name: &str) -> bool {
        if name == "event" {
            return self.event_player == Some(entity.id);
        }
        if name == "hostile" {
            return self.hostility.hostile(self.entities, entity, self.party);
        }
        mark(entity, own, name)
    }
}

pub(super) struct AliasContext {
    pub zone: u16,
    pub own_nation: u8,
    pub enemy_nation: u8,
    pub gm: bool,
}

pub(super) fn characters(entities: &EntityStore) -> impl Iterator<Item = &Entity> {
    entities
        .own_entity()
        .into_iter()
        .chain(entities.remote())
        .filter(|entity| entity.kind.is_character())
}

pub(super) fn eligible(entity: &Entity, dead_players: bool) -> bool {
    entity.kind.is_character()
        && (entity.life == Life::Alive
            || dead_players
                && entity.kind == Kind::Player
                && matches!(entity.life, Life::Doomed | Life::Dying | Life::Corpse))
}

pub(super) fn position(entity: &Entity) -> Vec3 {
    entity.motion.displayed.position
}

pub(crate) fn head(entity: &Entity, position: Vec3, raise: f32, sitting_root: Option<f32>) -> Vec3 {
    let height = entity.traits.height;
    let adjustment = sitting_root
        .filter(|_| entity.sitting())
        .map_or(0.0, |root| root - height * 0.5);
    position + Vec3::Y * (height * (1.0 + raise) + adjustment)
}

fn template<'a>(
    entity: &Entity,
    tables: &'a BTreeMap<String, Table>,
) -> Option<cs_formats::table::RowRef<'a>> {
    tables.get(NPC_TEMPLATES)?.get(entity.template)
}

pub(crate) fn npc_type(entity: &Entity, tables: &BTreeMap<String, Table>) -> Option<u8> {
    Some(match template(entity, tables)?.get("type") {
        Some(Column::UInt(value)) => u8::try_from(value).unwrap_or_default(),
        _ => 0,
    })
}

fn name_always(entity: &Entity, tables: &BTreeMap<String, Table>) -> bool {
    let row = tables.get(LOOKS).and_then(|table| table.get(entity.traits.look?));
    matches!(
        row.and_then(|row| row.get("name_always")),
        Some(Column::Bool(true))
    )
}

pub(crate) fn mark(entity: &Entity, own: &Entity, name: &str) -> bool {
    fn clan(entity: &Entity) -> Option<&SocialClan> {
        entity.social.as_ref()?.clan.as_ref().filter(|clan| clan.id != 0)
    }
    match name {
        "gm" => rules::gm_mark(entity.state, name),
        "own_clan" => clan(entity).zip(clan(own)).is_some_and(|(a, b)| a.id == b.id),
        "allied_clan" => clan(entity).zip(clan(own)).is_some_and(|(a, b)| {
            (entity.id == own.id || a.id != b.id) && a.alliance != 0 && a.alliance == b.alliance
        }),
        "in_party" => entity.state & state_bits::IN_PARTY != 0,
        "party_leader" => entity.state & state_bits::PARTY_LEADER != 0,
        "recruiting" => entity.state & state_bits::RECRUIT_MASK != 0,
        "reported" => crate::m12::standing::reported(entity),
        _ => {
            name.strip_prefix("clan_duty:")
                .and_then(|duty| duty.parse::<u8>().ok())
                .is_some_and(|duty| clan(entity).is_some_and(|clan| clan.duty == duty))
                || name
                    .strip_prefix("title:")
                    .and_then(|title| title.parse::<u16>().ok())
                    .is_some_and(|title| entity.standing.is_some_and(|standing| standing.title == title))
        }
    }
}

fn line(text: String, style: &TextStyle, colour: u32) -> Line {
    Line {
        text,
        style: style.clone(),
        colour,
        wrap: None,
    }
}

fn uint<'a>(value: impl Into<u64>) -> Value<'a> {
    Value::UInt(value.into())
}
