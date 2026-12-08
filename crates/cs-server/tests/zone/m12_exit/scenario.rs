use std::{collections::BTreeSet, fmt::Display, str::FromStr};

use cs_formats::table::{KeyRef, RowRef, Value as Cell};
use cs_profile::ProfileValue;
use serde::Deserialize;

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Env(pub bool);

impl Env {
    pub fn point<const N: usize>(self, key: &str) -> Option<[f32; N]> {
        self.points(key).map(|points| {
            let [point] = points.as_slice() else {
                panic!("CS_M12_EXIT_{key} must specify one point");
            };
            *point
        })
    }

    pub fn get<T: FromStr>(self, key: &str) -> Option<T> {
        self.raw(key).map(|value| parse(key, &value))
    }

    pub fn list<T: FromStr>(self, key: &str) -> Option<Vec<T>> {
        self.raw(key)
            .map(|value| value.split(',').map(|part| parse(key, part)).collect())
    }

    pub fn points<const N: usize>(self, key: &str) -> Option<Vec<[f32; N]>> {
        self.raw(key).map(|value| {
            value
                .split(':')
                .map(|point| {
                    let coords: Vec<f32> = point.split(',').map(|coord| parse(key, coord)).collect();
                    assert!(
                        coords.iter().all(|value| value.is_finite()),
                        "invalid CS_M12_EXIT_{key}"
                    );
                    coords
                        .try_into()
                        .unwrap_or_else(|_| panic!("invalid CS_M12_EXIT_{key} coordinate count"))
                })
                .collect()
        })
    }

    fn raw(self, key: &str) -> Option<String> {
        if !self.0 {
            return None;
        }
        match std::env::var(format!("CS_M12_EXIT_{key}")) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => panic!("invalid CS_M12_EXIT_{key}"),
        }
    }

    pub fn check<T: FromStr + PartialEq>(self, key: &str, actual: T) {
        assert!(
            self.get(key).is_none_or(|expected: T| expected == actual),
            "CS_M12_EXIT_{key} does not match the session"
        );
    }
}

fn parse<T: FromStr>(key: &str, value: &str) -> T {
    value
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("invalid CS_M12_EXIT_{key}"))
}

#[derive(Deserialize)]
pub(super) struct War {
    pub id: u16,
    pub kind: String,
    pub name: String,
    pub zones: Vec<ZoneId>,
    pub nations: Vec<u8>,
    pub min_level: u16,
    pub max_level: u16,
    pub max_minutes: u32,
    pub cap: u16,
    pub commanders: u8,
    pub arrival_protect: u8,
    pub reward_min_seconds: u32,
    pub reward_online: bool,
    pub timer: Option<Timer>,
    pub closing: Vec<Step>,
    #[serde(default)]
    pub steps: Vec<Step>,
    pub notices: BTreeMap<String, Notice>,
}

#[derive(Deserialize)]
pub(super) struct Timer {
    pub kind: u16,
    pub slot: u8,
    pub zones: Vec<ZoneId>,
}

#[derive(Deserialize)]
pub(super) struct Step {
    pub at: u16,
    pub action: String,
    pub text: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Notice {
    Key(String),
    Spec { text: String, kind: String },
}

impl Notice {
    pub fn text(&self) -> &str {
        match self {
            Self::Key(text) | Self::Spec { text, .. } => text,
        }
    }

    pub fn kind<'a>(&'a self, default: &'a str) -> &'a str {
        match self {
            Self::Key(_) => default,
            Self::Spec { kind, .. } => kind,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Castle {
    pub id: u8,
    pub war: u16,
    pub fee: u64,
    pub fee_step: u64,
    pub rate_max: u8,
    pub objective: Option<u8>,
    pub towns: Vec<Vec<ZoneId>>,
}

#[derive(Deserialize)]
pub(super) struct Section {
    pub section: u8,
    pub source: String,
    pub rows: usize,
}

pub(super) struct Scenario {
    pub env: Env,
    pub seed: u64,
    pub level: u16,
    pub nations: [u8; 2],
    pub start: [ZoneId; 2],
    pub war: Option<War>,
    pub zone: Option<ZoneId>,
    pub siege: Option<(Castle, War)>,
    pub duel: Option<ZoneId>,
    pub ranking: Option<u8>,
    pub duty: u8,
    pub gm: GmLevel,
}

impl Scenario {
    pub fn new(content: &ContentBundle, env: Env) -> Self {
        let mut wars: Vec<War> = records(content, "war.definitions");
        let war_id = env.get::<u16>("WAR");
        let war = wars
            .iter()
            .position(|war| war.kind == "nation" && war_id.is_none_or(|id| id == war.id))
            .map(|index| wars.remove(index));
        assert!(
            war.is_some() || war_id.is_none(),
            "configured nation war ID is unavailable"
        );
        let zone = war.as_ref().map(|war| {
            check_monuments(content, env, war.id);
            let zone = env.get("ZONE").unwrap_or(war.zones[0]);
            assert!(
                war.zones.contains(&zone),
                "configured war zone {zone} is unavailable"
            );
            env.check("ENTRY_LEVEL", war.min_level);
            env.check("CAP_PER_NATION", war.cap);
            env.check("PROTECTION_S", war.arrival_protect);
            env.check("ELIGIBLE_S", war.reward_min_seconds);
            if let Some(timer) = &war.timer {
                env.check("TIMER_KIND", timer.kind);
                env.check("TIMER_SLOT", timer.slot);
            }
            assert!(
                war.cap == 0 || war.cap >= 4,
                "nation war {} capacity is below four",
                war.id
            );
            zone
        });
        let nations = env.list("NATIONS").unwrap_or_else(|| {
            war.as_ref()
                .map(|war| war.nations.clone())
                .filter(|nations| !nations.is_empty())
                .unwrap_or_else(|| {
                    rows(content, "nations")
                        .filter_map(|row| number(row, "id"))
                        .collect()
                })
        });
        let [a, b] = *nations
            .get(..2)
            .and_then(|nations| <&[u8; 2]>::try_from(nations).ok())
            .expect("T-WAR-16 fixture requires two nations");
        assert!(
            a != b && a != 0 && b != 0,
            "T-WAR-16 fixture requires distinct, nonzero nations"
        );
        if let Some(war) = &war {
            assert!(
                war.nations.is_empty() || [a, b].iter().all(|nation| war.nations.contains(nation)),
                "configured nation IDs cannot enter war {}",
                war.id
            );
        }
        let level = env.get("LEVEL").unwrap_or_else(|| {
            war.as_ref()
                .map_or(1, |war| war.min_level)
                .max(int(content, "ruler.vote_min_level"))
                .max(int(content, "clans.create_level"))
                .max(1)
        });
        if let Some(war) = &war {
            assert!(
                level >= war.min_level && (war.max_level == 0 || level <= war.max_level),
                "configured level is outside war {} admission bounds",
                war.id
            );
        }
        check_optional_layout(content, env, &wars);
        let castle_id = env.get::<u8>("CASTLE");
        let siege = records::<Castle>(content, "castle.definitions")
            .into_iter()
            .find(|castle| castle_id.is_none_or(|id| id == castle.id))
            .map(|castle| {
                let war = wars
                    .into_iter()
                    .find(|war| war.id == castle.war && war.kind == "siege")
                    .expect("castle has no siege war");
                env.check("SIEGE", war.id);
                env.check("SIEGE_FEE", castle.fee);
                env.check("CASTLE_FEE_STEP", castle.fee_step);
                env.check("SIEGE_MINUTES", war.max_minutes);
                if let Some(index) = castle.objective {
                    env.check("SIEGE_OBJECTIVE", index);
                }
                (castle, war)
            });
        assert!(
            siege.is_some() || castle_id.is_none(),
            "configured castle ID is unavailable"
        );

        let restricted: BTreeSet<_> = war
            .iter()
            .flat_map(|war| war.zones.iter().copied())
            .chain(siege.iter().flat_map(|(_, war)| war.zones.iter().copied()))
            .collect();
        let home_overrides = env.list::<ZoneId>("HOME_ZONES");
        let start = [a, b].map(|nation| {
            let valid = |zone| content.hosted_zones.contains_key(&zone) && !restricted.contains(&zone);
            let home = rows(content, "nation_homes")
                .filter(|row| number(*row, "nation") == Some(nation))
                .filter_map(|row| number(row, "zone"))
                .find(|&zone| valid(zone));
            if let Some(override_zones) = &home_overrides {
                let zone = override_zones[usize::from(nation == b)];
                assert!(valid(zone), "configured home zone {zone} is unavailable");
                return zone;
            }
            home.or_else(|| {
                rows(content, "zones")
                    .filter(|row| number(*row, "home_nation") == Some(nation))
                    .filter_map(|row| number(row, "id"))
                    .find(|&zone| valid(zone))
            })
            .or_else(|| content.hosted_zones.keys().copied().find(|&zone| valid(zone)))
            .unwrap_or_else(|| panic!("no entry zone for nation {nation}"))
        });
        let ranking = env.get("CLAN_RANKING").or_else(|| {
            rows(content, "rankings")
                .find(|row| {
                    text(*row, "subject") == Some("clan")
                        && matches!(row.get("sets_clan_ranking"), Some(Cell::Bool(true)))
                })
                .and_then(|row| number(row, "id"))
        });
        let arenas = ids::<ZoneId>(content, "duel.arenas");
        let duel = env.get("DUEL_ZONE").or_else(|| arenas.first().copied());
        assert!(
            duel.is_none_or(|zone| arenas.contains(&zone)),
            "configured duel zone is unavailable"
        );
        let duty = int(content, "war.commander_duty");
        env.check("COMMANDER_DUTY", duty);
        env.check("PLAYERS_PER_NATION", 4u8);
        let gm = GmLevel::try_from(env.get("HELPER_GM").unwrap_or(3)).expect("invalid helper GM level");
        assert!(
            gm >= GmLevel::Administrator,
            "exit helper must be able to add clan members"
        );
        Self {
            env,
            seed: env.get("SEED").unwrap_or(124_016),
            level,
            nations: [a, b],
            start,
            war,
            zone,
            siege,
            duel,
            ranking,
            duty,
            gm,
        }
    }
}

fn check_monuments(content: &ContentBundle, env: Env, war: u16) {
    let Some(indices) = env.list::<u8>("MONUMENT_INDICES") else {
        return;
    };
    let positions = env.points::<2>("MONUMENT_XZ");
    if let Some(points) = &positions {
        assert_eq!(points.len(), indices.len(), "monument anchor count");
    }
    for (order, index) in indices.into_iter().enumerate() {
        let row = rows(content, "war_objectives")
            .find(|row| {
                number(*row, "war") == Some(war)
                    && number(*row, "index") == Some(index)
                    && text(*row, "kind") == Some("monument")
            })
            .unwrap_or_else(|| panic!("war {war} has no monument index {index}"));
        if let Some(points) = &positions {
            assert!(
                contains_xz(row, points[order]),
                "war {war} monument {index} anchor is outside its area"
            );
        }
    }
}

pub(super) fn contains_xz(row: RowRef<'_>, [x, z]: [f32; 2]) -> bool {
    let Some(Cell::List(area)) = row.get("area") else {
        return false;
    };
    let limits: Vec<_> = area
        .into_iter()
        .filter_map(|value| match value {
            Cell::F32(value) => Some(value),
            _ => None,
        })
        .collect();
    matches!(limits.as_slice(), [xmin, zmin, xmax, zmax]
        if (*xmin..=*xmax).contains(&x) && (*zmin..=*zmax).contains(&z))
}

fn check_optional_layout(content: &ContentBundle, env: Env, wars: &[War]) {
    if let Some(id) = env.get::<u16>("WAVE_WAR") {
        let war = wars
            .iter()
            .find(|war| war.id == id && war.kind == "event")
            .unwrap_or_else(|| panic!("no event war {id}"));
        env.check("WAVE_ZONE", war.zones[0]);
        for (key, action) in [("GATHER_S", "gather"), ("WAVE_START_S", "waves")] {
            if let Some(expected) = env.get::<u16>(key) {
                assert!(
                    war.steps
                        .iter()
                        .any(|step| step.at == expected && step.action == action),
                    "event war {id} does not have the configured {action} step"
                );
            }
        }
        if let Some(waves) = env.raw("WAVES") {
            let configured = waves
                .split(',')
                .map(|wave| {
                    let fields: Vec<_> = wave.split(':').collect();
                    let [at, template, count, x, z] = fields.as_slice() else {
                        panic!("invalid CS_M12_EXIT_WAVES row");
                    };
                    (
                        parse::<u32>("WAVES", at),
                        parse::<u32>("WAVES", template),
                        parse::<u16>("WAVES", count),
                        parse::<f32>("WAVES", x),
                        parse::<f32>("WAVES", z),
                    )
                })
                .collect::<Vec<_>>();
            let actual = rows(content, "war_waves")
                .filter(|row| number(*row, "war") == Some(id))
                .map(|row| {
                    let float = |key| match row.get(key) {
                        Some(Cell::F32(n)) => n,
                        _ => panic!("event war {id} has no wave {key} coordinate"),
                    };
                    (
                        number(row, "at").unwrap(),
                        number(row, "template").unwrap(),
                        number(row, "count").unwrap(),
                        float("x"),
                        float("z"),
                    )
                })
                .collect::<Vec<_>>();
            assert!(
                actual == configured,
                "event war {id} wave schedule does not match the configured rows"
            );
        }
    }
    if let Some(zone) = env.get::<ZoneId>("ARENA_ZONE") {
        assert!(
            ids::<ZoneId>(content, "arena.stadium_zones").contains(&zone),
            "unavailable group arena zone {zone}"
        );
    }
    if let Some(zone) = env.get::<ZoneId>("ARENA_LOBBY_ZONE") {
        assert!(
            content.hosted_zones.contains_key(&zone),
            "unavailable group arena lobby zone {zone}"
        );
    }
}

pub(super) fn rows<'a>(content: &'a ContentBundle, key: &str) -> impl Iterator<Item = RowRef<'a>> {
    content.tables.get(key).into_iter().flat_map(|table| table.rows())
}

pub(super) fn number<T: TryFrom<u64>>(row: RowRef<'_>, key: &str) -> Option<T> {
    match row.get(key)? {
        Cell::UInt(n) => n.try_into().ok(),
        Cell::Int(n) => u64::try_from(n).ok()?.try_into().ok(),
        _ => None,
    }
}

pub(super) fn text<'a>(row: RowRef<'a>, key: &str) -> Option<&'a str> {
    cell_text(&row.get(key)?)
}

fn cell_text<'a>(cell: &Cell<'a>) -> Option<&'a str> {
    match cell {
        Cell::Str(text) | Cell::Text(text) | Cell::Enum { name: text, .. } => Some(text),
        _ => None,
    }
}

pub(super) fn int<T: TryFrom<i64> + Default>(content: &ContentBundle, key: &str) -> T {
    content
        .profile
        .int(key)
        .and_then(|value| value.try_into().ok())
        .unwrap_or_default()
}

pub(super) fn ids<T: TryFrom<i64>>(content: &ContentBundle, key: &str) -> Vec<T> {
    content
        .profile
        .list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|value| {
            if let ProfileValue::Int(value) = value {
                (*value).try_into().ok()
            } else {
                None
            }
        })
        .collect()
}

pub(super) fn records<T: serde::de::DeserializeOwned>(content: &ContentBundle, key: &str) -> Vec<T> {
    content
        .profile
        .list(key)
        .unwrap_or_default()
        .iter()
        .map(|value| {
            #[derive(Deserialize)]
            struct Record<T> {
                entry: T,
            }
            toml::from_str::<Record<T>>(&format!("entry = {value}"))
                .unwrap_or_else(|_| panic!("cannot read profile records {key}"))
                .entry
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(super) struct Npc {
    pub zone: ZoneId,
    pub template: u32,
    pub menu: Vec<(u16, u8)>,
    pub spawn_at: Option<[f32; 2]>,
}

#[derive(Clone, Copy)]
pub(super) struct Action<'a> {
    pub name: &'a str,
    pub arg: Option<u32>,
    pub through: Option<u32>,
}

pub(super) fn npc(
    content: &ContentBundle,
    action: Action<'_>,
    template: Option<u32>,
    zones: impl Fn(ZoneId) -> bool,
    xyz: Option<[f32; 3]>,
    fallback: Option<ZoneId>,
) -> Option<Npc> {
    let path = |id| {
        if template.is_some_and(|wanted| id != wanted) {
            return None;
        }
        let row = content.tables.get("npc_combat")?.get(id)?;
        if let Some(menu) = number(row, "menu") {
            menu_path(content, menu, action, &mut Vec::new())
        } else if action.through.is_none()
            && (text(row, "feature") == Some(action.name)
                || (action.name == "shop"
                    && text(row, "feature").is_none()
                    && number::<u32>(row, "shop")
                        .is_some_and(|shop| action.arg.is_none_or(|arg| arg == shop))))
        {
            Some(Vec::new())
        } else {
            None
        }
    };
    let placed = content
        .hosted_zones
        .keys()
        .copied()
        .filter(|&zone| zones(zone))
        .find_map(|zone| {
            content.server_data.spawns(zone).find_map(|spawn| {
                if xyz.is_some_and(|expected| {
                    spawn.spawn.position.is_none_or(|position| {
                        expected.iter().zip(position).any(|(a, b)| (a - b).abs() > 0.25)
                    })
                }) {
                    return None;
                }
                Some(Npc {
                    zone,
                    template: spawn.spawn.template,
                    menu: path(spawn.spawn.template)?,
                    spawn_at: None,
                })
            })
        });
    let found = placed.or_else(|| {
        let zone = fallback?;
        let hosted = &content.hosted_zones[&zone];
        assert!(zones(zone), "fallback zone {zone} is outside the service zones");
        let [x, _, z] = xyz.unwrap_or(hosted.data.start.position);
        rows(content, "npc_templates").find_map(|row| {
            let KeyRef::U32(template) = row.key() else {
                return None;
            };
            if text(row, "kind") != Some("npc") {
                return None;
            }
            let menu = path(template)?;
            assert!(
                !content
                    .server_data
                    .spawns(zone)
                    .any(|spawn| spawn.spawn.template == template),
                "NPC template {template} has a spawn in zone {zone} outside the configured position"
            );
            Some(Npc {
                zone,
                template,
                menu,
                spawn_at: Some([x, z]),
            })
        })
    });
    assert!(
        found.is_some() || template.is_none(),
        "configured NPC has no reachable {} action",
        action.name
    );
    found
}

fn menu_path(
    content: &ContentBundle,
    menu: u32,
    action: Action<'_>,
    seen: &mut Vec<u32>,
) -> Option<Vec<(u16, u8)>> {
    if seen.contains(&menu) {
        return None;
    }
    seen.push(menu);
    let row = content.tables.get("npc_menus")?.get(menu)?;
    let Cell::List(choices) = row.get("choices")? else {
        return None;
    };
    let path = choices.into_iter().enumerate().find_map(|(index, choice)| {
        let fields: BTreeMap<_, _> = choice.record_fields()?.collect();
        let kind = cell_text(fields.get("action")?)?;
        let arg = match fields.get("arg") {
            Some(Cell::UInt(arg)) => u32::try_from(*arg).ok(),
            _ => None,
        };
        let mut path = vec![(menu.try_into().ok()?, index.try_into().ok()?)];
        if kind == "menu" {
            path.extend(menu_path(content, arg?, action, seen)?);
        } else if kind != action.name
            || action.arg.is_some_and(|expected| arg != Some(expected))
            || action.through.is_some_and(|expected| !seen.contains(&expected))
        {
            return None;
        }
        Some(path)
    });
    seen.pop();
    path
}

pub(super) fn skip(label: &str, step: &str, reason: impl Display) {
    println!("T-WAR-16 {label} {step} skipped ({reason})");
}
