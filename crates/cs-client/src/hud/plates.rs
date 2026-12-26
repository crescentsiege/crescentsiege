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
                let (position, pose_height) = (frame.pose)(entity)?;
                let anchor = head(entity, position, frame.settings.plate_head_raise, pose_height);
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
        // HUD-073 (Q-2052): the suffix goes on every name, an empty one included, so its line is the suffix alone.
        if gm_view {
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
            let gm_view = frame.gm_level >= frame.settings.gm_level;
            self.npc_lines(frame.text, frame.tables, gm_view, entity, colour, lines);
        }
    }

    /// An NPC's GM line (with `gm_view`) and title line. The GM line's `{type}` is the NPC's flag byte
    /// ([`npc_flag`], Q-1774); the title line follows its type (Q-1749: the assigned type first).
    fn npc_lines(
        &self,
        text: Text<'_>,
        tables: &BTreeMap<String, Table>,
        gm_view: bool,
        entity: &Entity,
        colour: u32,
        lines: &mut Vec<Line>,
    ) {
        let npc_type = npc_type(entity, tables).unwrap_or_default();
        if gm_view {
            let info = text.hud(
                HudString::GmNpc,
                &[("id", uint(entity.id)), ("type", uint(npc_flag(entity)))],
            );
            lines.push(line(info, &self.info_style, 0xff00ff00));
        }
        if (self.title_types.is_empty() || self.title_types.contains(&npc_type))
            && let Some(Column::Text(title)) = template(entity, tables).and_then(|row| row.get("title"))
            && !title.is_empty()
        {
            let title = text.hud(
                HudString::NpcTitle,
                &[("title", Value::Text(&text.format(title, &[])))],
            );
            lines.push(line(title, &self.npc_title_style, colour));
        }
    }
}

/// A character's position and the pose height [`head`] takes (HUD-072).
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

/// HUD-072: the head point a plate stacks up from. `pose_height` is the pose's measure the scene gives
/// ([`cs_engine::scene::entities::EntityScene::world_text_pose`]): the root joint's height above the position while
/// sitting, which moves the anchor by (root − height / 2), or a dead player's held body height once its death clip has
/// ended, which stands in for the height (Q-2305). Without one the standing anchor stays.
pub(crate) fn head(entity: &Entity, position: Vec3, raise: f32, pose_height: Option<f32>) -> Vec3 {
    let standing = entity.traits.height;
    let (height, adjustment) = match pose_height {
        Some(body) if cs_engine::scene::entities::plate_follows_body(entity) => (body, 0.0),
        Some(root) if entity.sitting() => (standing, root - standing * 0.5),
        _ => (standing, 0.0),
    };
    position + Vec3::Y * (height * (1.0 + raise) + adjustment)
}

fn template<'a>(
    entity: &Entity,
    tables: &'a BTreeMap<String, Table>,
) -> Option<cs_formats::table::RowRef<'a>> {
    tables.get(NPC_TEMPLATES)?.get(entity.template)
}

/// Q-1749: the type every client lookup uses for an NPC or monster: the type its spawn assigned
/// (`Entity::npc_type`), else its template's `type` (0 when the row has none). None when neither is known.
pub(crate) fn npc_type(entity: &Entity, tables: &BTreeMap<String, Table>) -> Option<u8> {
    effective_npc_type(entity.npc_type, template(entity, tables))
}

/// HUD-073 (Q-1774): an NPC's flag byte, the GM line's `{type}`. No message sets it, so it is 0 for every NPC; its
/// template or assigned type never stands in for it.
const fn npc_flag(_entity: &Entity) -> u8 {
    0
}

/// `npc_type` before the entity exists: the assigned type `assigned`, else the template row's `type`.
pub(crate) fn effective_npc_type(
    assigned: Option<u8>,
    template: Option<cs_formats::table::RowRef<'_>>,
) -> Option<u8> {
    assigned.or_else(|| {
        Some(match template?.get("type") {
            Some(Column::UInt(value)) => u8::try_from(value).unwrap_or_default(),
            _ => 0,
        })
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

#[cfg(test)]
mod type_tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::{
        strings::{self, Catalog},
        table::{NoResolver, RowInput, TableBuilder},
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    use super::*;
    use crate::{
        front::roles::FrontContent,
        session::messages::{CharState, EntityKind as WireKind},
        world::{
            entities::WorldEntities,
            hostility::{Hostility, ZoneRules},
        },
    };

    const NPC: u32 = 5;
    const ENEMY: u32 = 0xffff8080;
    const NEUTRAL: u32 = 0xffc0c0ff;

    fn content() -> FrontContent {
        content_typed(0)
    }

    /// The fixture with the NPC template's `type` set to `template_type`.
    fn content_typed(template_type: u8) -> FrontContent {
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='type-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with(
                "profile/hud.toml",
                "relation.neutral_types = [{ zones = [], uses = ['name'], min_type = 5 }]\n\
                 plate.npc_title_types = [5]\n",
            );
        let profile = Profile::load(&source, &profile_schema().unwrap(), &tables).unwrap();
        let mut content = FrontContent::empty(profile).unwrap();
        let mut templates = TableBuilder::new(tables.get(NPC_TEMPLATES).unwrap());
        assert!(
            templates.push_row(
                RowInput::new(())
                    .with("id", 1u32)
                    .with("type", template_type)
                    .with("title", "hud.fixture.title")
            )
        );
        content.tables.insert(
            NPC_TEMPLATES.into(),
            Table::from_bytes(templates.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        content
    }

    fn catalog() -> Catalog {
        let strings = strings::parse_source(
            "en",
            "hud",
            b"'hud.plate.gm_npc'='#{id} type {type}'\n'hud.plate.npc_title'='[{title}]'\n\
              'hud.plate.gm_level'=' ({level})'\n\
              'hud.fixture.title'='Keeper'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/hud.csstr", strings::write(&strings).unwrap())
            .unwrap();
        catalog
    }

    fn npc_spawn() -> ServerMessage {
        ServerMessage::EntitySpawn {
            id: NPC,
            kind: WireKind::Npc,
            template: 1,
            name: String::new(),
            position: [0.0, 0.0, 2.0],
            heading: 0.0,
            nation: 2,
            level: 1,
            hp_pct: 100,
            state: 0,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        }
    }

    fn world(content: &FrontContent) -> WorldEntities {
        let mut world = WorldEntities::new(&content.profile, 1);
        assert!(world.observe(
            &ServerMessage::EnterWorld {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharState {
                    id: 1,
                    name: "Tester".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                    hp: 100,
                    hp_max: 100,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            content,
            0.0
        ));
        assert!(world.observe(&npc_spawn(), content, 0.0));
        world
    }

    /// The NPC's name colour and its GM and title lines.
    fn plate(content: &FrontContent, catalog: &Catalog, world: &WorldEntities) -> (u32, Vec<String>) {
        let plates = Plates::new(&content.profile, &HudSettings::from_profile(&content.profile));
        let text = Text {
            profile: &content.profile,
            catalog,
            language: "en",
        };
        let frame = NameFrame {
            marks: PlateMarks {
                entities: &world.store,
                hostility: Hostility::new(content, 1, ZoneRules::default(), &[]),
                event_player: None,
                party: &[],
            },
            tables: &content.tables,
            text,
            zone: 1,
            gm_level: 0,
            gm_threshold: 1,
        };
        let own = world.store.own_entity().unwrap();
        let npc = world.store.get(NPC).unwrap();
        let colour = plates.name_line(frame, own, npc).unwrap().colour;
        let mut lines = Vec::new();
        plates.npc_lines(text, &content.tables, true, npc, colour, &mut lines);
        (colour, lines.into_iter().map(|line| line.text).collect())
    }

    /// Q-1749 (MSG-001 `EntitySpawn.npc_type`, HUD-070, HUD-011): the type a spawn assigns an NPC replaces its
    /// template's in the plate's relation (here the neutral name colour) and the title types; a later spawn without
    /// it goes back to the template's type. The GM line's `{type}` stays the flag byte, 0 (Q-1774).
    #[test]
    fn q_1749_plates_prefer_the_assigned_npc_type_until_a_spawn_without_it() {
        let content = content();
        let catalog = catalog();
        let mut world = world(&content);
        assert_eq!(world.store.get(NPC).unwrap().npc_type, None);
        assert_eq!(
            plate(&content, &catalog, &world),
            (ENEMY, vec!["#5 type 0".to_owned()])
        );
        world.store.set_npc_type(NPC, Some(5));
        assert_eq!(
            plate(&content, &catalog, &world),
            (NEUTRAL, vec!["#5 type 0".to_owned(), "[Keeper]".to_owned()])
        );
        assert!(world.observe(&npc_spawn(), &content, 1.0));
        assert_eq!(world.store.get(NPC).unwrap().npc_type, None);
        assert_eq!(
            plate(&content, &catalog, &world),
            (ENEMY, vec!["#5 type 0".to_owned()])
        );
    }

    /// Q-1749 (MSG-001 `EntitySpawn.npc_type`, ENT-014, HUD-011, HUD-070): a spawn carrying `npc_type` gives the NPC
    /// that type, which its plate's relation and title follow (the GM line's `{type}` is the flag byte, Q-1774); a
    /// re-spawn of the same id without it replaces the record in place and goes back to the template's type.
    #[test]
    fn q_1749_a_typed_spawn_sets_the_plate_type_and_a_spawn_without_it_resets_it() {
        let content = content();
        let catalog = catalog();
        let mut world = world(&content);
        let mut typed = npc_spawn();
        if let ServerMessage::EntitySpawn { npc_type, .. } = &mut typed {
            *npc_type = Some(5);
        }
        assert!(world.observe(&typed, &content, 1.0));
        assert_eq!(world.store.get(NPC).unwrap().npc_type, Some(5));
        assert_eq!(
            plate(&content, &catalog, &world),
            (NEUTRAL, vec!["#5 type 0".to_owned(), "[Keeper]".to_owned()])
        );
        assert!(world.observe(&npc_spawn(), &content, 2.0));
        assert_eq!(world.store.get(NPC).unwrap().npc_type, None);
        assert_eq!(
            plate(&content, &catalog, &world),
            (ENEMY, vec!["#5 type 0".to_owned()])
        );
    }

    /// HUD-072 (Q-2305): a dead player's plate anchor follows the held body once the death clip has ended (the scene's
    /// held body height × (1 + raise), the sitting move no longer applied), the own player and other players alike,
    /// until the player stands again; while the clip still plays, and without a pose height (no skeleton), the
    /// standing anchor stays. An NPC's corpse keeps it.
    #[test]
    fn hud_072_a_dead_players_anchor_follows_the_held_body_until_it_stands() {
        const OTHER: u32 = 7;
        let content = content();
        let mut world = world(&content);
        let mut other = npc_spawn();
        if let ServerMessage::EntitySpawn {
            id,
            kind,
            template,
            player,
            social,
            ..
        } = &mut other
        {
            *id = OTHER;
            *kind = WireKind::Player;
            *template = 0;
            *player = Some(crate::session::messages::SpawnPlayer { race: 1, class: 1 });
            *social = Some(crate::session::messages::SocialTag {
                clan: None,
                mark: 0,
                room: None,
            });
        }
        assert!(world.observe(&other, &content, 0.0));
        let at = Vec3::new(1.0, 2.0, 3.0);
        let raise = 0.1;
        // The body's height as the scene measures it (the highest held joint, lifted when flat).
        let body = 0.55;
        let anchor = |world: &WorldEntities, id| {
            let entity = world.store.get(id).unwrap();
            let standing = at + Vec3::Y * entity.traits.height * (1.0 + raise);
            (
                head(entity, at, raise, Some(body)),
                head(entity, at, raise, None),
                standing,
            )
        };
        let standing_only = |world: &WorldEntities, id, why: &str| {
            let (with_body, without, standing) = anchor(world, id);
            assert_eq!(with_body, standing, "{id}: {why}");
            assert_eq!(without, standing, "{id}: {why}");
        };

        let die_max = f64::from(world.store.settings().die_max);
        for id in [1, OTHER, NPC] {
            world.store.death(id, 1.0);
            assert_eq!(world.store.get(id).unwrap().life, Life::Dying, "{id}");
            standing_only(&world, id, "the death clip still plays");
        }
        // Died while sitting: the sitting move no longer applies once the body is held.
        world
            .store
            .update_state(OTHER, state_bits::DEAD | state_bits::SITTING, 0, 1.0)
            .unwrap();
        world.store.finish_presentation(1.0 + die_max);
        for id in [1, OTHER] {
            assert_eq!(world.store.get(id).unwrap().life, Life::Corpse, "{id}");
            let (with_body, without, standing) = anchor(&world, id);
            assert_eq!(
                with_body,
                at + Vec3::Y * body * (1.0 + raise),
                "{id}: the held body"
            );
            assert_eq!(without, standing, "{id}: no skeleton");
        }
        assert_eq!(world.store.get(NPC).unwrap().life, Life::Corpse);
        standing_only(&world, NPC, "an NPC's plate does not follow its body");

        world.store.update_state(OTHER, 0, 100, 10.0).unwrap();
        world.store.respawn(100);
        for id in [1, OTHER] {
            assert_eq!(world.store.get(id).unwrap().life, Life::Alive, "{id}");
            standing_only(&world, id, "stood again");
        }
    }

    /// HUD-073 (Q-2052): in GM view an empty name still gets the level suffix, so its line is drawn holding the
    /// suffix alone; outside GM view the empty name has no line.
    #[test]
    fn q_2052_gm_view_gives_an_empty_name_the_level_suffix() {
        let content = content();
        let catalog = catalog();
        let world = world(&content);
        let plates = Plates::new(&content.profile, &HudSettings::from_profile(&content.profile));
        let text = Text {
            profile: &content.profile,
            catalog: &catalog,
            language: "en",
        };
        let frame = |gm_level| NameFrame {
            marks: PlateMarks {
                entities: &world.store,
                hostility: Hostility::new(&content, 1, ZoneRules::default(), &[]),
                event_player: None,
                party: &[],
            },
            tables: &content.tables,
            text,
            zone: 1,
            gm_level,
            gm_threshold: 1,
        };
        let own = world.store.own_entity().unwrap();
        let npc = world.store.get(NPC).unwrap();
        assert_eq!(npc.name, "");
        assert_eq!(
            plates.name_line(frame(1), own, npc).map(|line| line.text),
            Some(" (1)".to_owned())
        );
        assert_eq!(
            plates.name_line(frame(0), own, npc).map(|line| line.text),
            Some(String::new())
        );
    }

    /// HUD-073 (Q-1774): in GM view the NPC info line's `{type}` is the NPC's flag byte, 0 since no message sets it,
    /// whatever the template's type or a Q-1749 assigned type; the title line still follows the NPC's type.
    #[test]
    fn q_1774_gm_line_type_is_the_flag_byte_while_the_title_follows_the_type() {
        let catalog = catalog();
        // Template type 5 (a title type): title shown, GM TYPE 0.
        let content = content_typed(5);
        let mut typed = world(&content);
        assert_eq!(npc_type(typed.store.get(NPC).unwrap(), &content.tables), Some(5));
        assert_eq!(
            plate(&content, &catalog, &typed),
            (NEUTRAL, vec!["#5 type 0".to_owned(), "[Keeper]".to_owned()])
        );
        // An assigned type 3 (not a title type) over template type 5: no title, GM TYPE still 0.
        typed.store.set_npc_type(NPC, Some(3));
        assert_eq!(
            plate(&content, &catalog, &typed),
            (ENEMY, vec!["#5 type 0".to_owned()])
        );
        // An assigned type 5 over template type 0: title shown, GM TYPE 0.
        let content = content_typed(0);
        let mut assigned = world(&content);
        assigned.store.set_npc_type(NPC, Some(5));
        assert_eq!(
            plate(&content, &catalog, &assigned),
            (NEUTRAL, vec!["#5 type 0".to_owned(), "[Keeper]".to_owned()])
        );
    }
}
