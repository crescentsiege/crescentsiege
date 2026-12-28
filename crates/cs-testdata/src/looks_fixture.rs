//! Synthetic player, NPC and single-part character for the looks dressing tests.

use std::collections::BTreeMap;

use cs_formats::{
    character::{
        descriptor::{self, Character},
        part::{self, PartData},
    },
    table::{KeyRef, Lookup, NoResolver},
};
use cs_profile::MemorySource;

use crate::{Error, profile_tables};

const HERO: &str = "characters/hero/hero.cschr";
const HEAD: &str = "characters/hero/head.part.glb";
const WHOLE: &str = "looks/parts/whole.part.glb";
const HAIR: &str = "looks/parts/hair00.part.glb";

const LOOKS_DATA: &str = r#"
[[row]]
id = 1
label = "Synthetic player"
character = "looks/1.cschr"
body = 1
face_pattern = "looks/parts/face{nn}.part.glb"
hair_pattern = "looks/parts/hair{nn}.part.glb"
joint_right = 7
death_effect = 1

[[row]]
id = 2
label = "Synthetic NPC"
character = "looks/2.cschr"

[[row]]
id = 3
label = "Synthetic whole character"
character = "looks/3.cschr"
"#;

const EFFECTS_DATA: &str = "
[[row]]
id = 1
label = 'Silent synthetic effect'
preload = false
";

pub(crate) fn add_files(files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), Error> {
    let profile_source = files.iter().filter(|(id, _)| id.starts_with("profile/"));
    let mut memory = MemorySource::new();
    for (id, bytes) in profile_source {
        memory.insert(id, bytes.clone());
    }
    let profile = profile_tables::load_profile(&memory)?;
    let effects = profile_tables::compile(profile.profile(), "effects", EFFECTS_DATA, &NoResolver)?;
    let resolve = |target: &str, key: KeyRef<'_>| {
        if target == "effects" {
            if effects.find(key).is_some() {
                Lookup::Found
            } else {
                Lookup::Missing
            }
        } else {
            Lookup::Unknown
        }
    };
    profile_tables::compile(profile.profile(), "looks", LOOKS_DATA, &resolve)?;
    files.insert("tables/effects.toml".into(), EFFECTS_DATA.as_bytes().to_vec());
    files.insert("tables/looks.toml".into(), LOOKS_DATA.as_bytes().to_vec());

    let mut player = descriptor::parse(asset(files, HERO)?).map_err(|source| Error::Descriptor {
        asset_id: HERO.into(),
        source,
    })?;
    player.parts.remove("head");
    player.parts.insert("face".into(), HEAD.into());
    player.parts.insert("hair".into(), HAIR.into());
    // Q-2476: the player look has no collision part, as player looks have none; the NPC look keeps the hero's.
    let mut player_look = player.clone();
    player_look.collision = None;
    add_descriptor(files, "looks/1.cschr", &player_look)?;
    add_descriptor(files, "looks/2.cschr", &player)?;

    let head = read_part(files, HEAD)?;
    for (id, width, height, bottom, depth) in [
        ("looks/parts/face00.part.glb", 1.0, 1.0, 1.60, 0.0),
        ("looks/parts/face07.part.glb", 0.82, 1.0, 1.60, 0.0),
        (HAIR, 1.15, 0.30, 1.84, 0.02),
        ("looks/parts/hair07.part.glb", 1.32, 0.50, 1.80, 0.03),
    ] {
        let mut variant = head.clone();
        for primitive in variant.lods.iter_mut().flatten().flatten() {
            for [x, y, z] in &mut primitive.positions {
                *x *= width;
                *y = bottom + (*y - 1.60) * height;
                *z += depth;
            }
        }
        add_part(files, id, &variant)?;
    }

    // A single skinned part holds the original upper body, lower body and head primitives.
    let mut whole = PartData::new(head.joints.clone());
    for id in [
        "characters/hero/upper.part.glb",
        "characters/hero/lower.part.glb",
        HEAD,
    ] {
        let part = read_part(files, id)?;
        let first_material = whole.materials.len();
        whole.materials.extend(part.materials);
        for (destination, source) in whole.lods.iter_mut().zip(part.lods) {
            if let Some(primitives) = source {
                destination
                    .get_or_insert_with(Vec::new)
                    .extend(primitives.into_iter().map(|mut primitive| {
                        primitive.material += first_material;
                        primitive
                    }));
            }
        }
    }
    add_part(files, WHOLE, &whole)?;
    player.parts = BTreeMap::from([("upper".into(), WHOLE.into())]);
    add_descriptor(files, "looks/3.cschr", &player)
}

fn missing(id: &str) -> Error {
    Error::ProfileOrTable {
        asset_id: id.into(),
        message: "missing synthetic asset".into(),
    }
}

fn asset<'a>(files: &'a BTreeMap<String, Vec<u8>>, id: &str) -> Result<&'a [u8], Error> {
    files.get(id).map(Vec::as_slice).ok_or_else(|| missing(id))
}

fn read_part(files: &BTreeMap<String, Vec<u8>>, id: &str) -> Result<PartData, Error> {
    part::read(asset(files, id)?).map_err(|source| Error::Part {
        asset_id: id.into(),
        source,
    })
}

fn add_part(files: &mut BTreeMap<String, Vec<u8>>, id: &str, part: &PartData) -> Result<(), Error> {
    let bytes = part.to_glb().map_err(|source| Error::Part {
        asset_id: id.into(),
        source,
    })?;
    files.insert(id.into(), bytes);
    Ok(())
}

fn add_descriptor(
    files: &mut BTreeMap<String, Vec<u8>>,
    id: &str,
    character: &Character,
) -> Result<(), Error> {
    let bytes = character.to_toml().into_bytes();
    descriptor::validate(&bytes).map_err(|source| Error::Descriptor {
        asset_id: id.into(),
        source,
    })?;
    files.insert(id.into(), bytes);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// The rows of the table source `path`.
    fn rows(files: &BTreeMap<String, Vec<u8>>, path: &str) -> Vec<toml::Table> {
        let text = std::str::from_utf8(asset(files, path).unwrap()).unwrap();
        let table: toml::Table = text.parse().unwrap();
        table["row"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row.as_table().unwrap().clone())
            .collect()
    }

    fn int(row: &toml::Table, column: &str) -> Option<i64> {
        row.get(column).and_then(toml::Value::as_integer)
    }

    /// The character of each look, by look ID.
    fn characters(files: &BTreeMap<String, Vec<u8>>) -> BTreeMap<i64, String> {
        rows(files, "tables/looks.toml")
            .iter()
            .map(|row| {
                (
                    int(row, "id").unwrap(),
                    row["character"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn collision(files: &BTreeMap<String, Vec<u8>>, character: &str) -> Option<String> {
        descriptor::parse(asset(files, character).unwrap())
            .unwrap()
            .collision
    }

    /// INP-052 (Q-2476): no player look of the test packages has a collision part, as player looks have none, so a
    /// pick on this content cannot pass through a collision part a real player lacks; an NPC or monster look keeps
    /// its own (CHR-050). In the package with looks (`generate_with_looks`) a player look is a `looks` row with the
    /// player dressing columns (`body`, `face_pattern`, `hair_pattern`); in the playtest package (`smoke`) it is the
    /// look its races name.
    #[test]
    fn q_2476_player_looks_of_the_test_packages_have_no_collision_part() {
        let mut files = crate::build_files().unwrap();
        add_files(&mut files).unwrap();
        let mut players = Vec::new();
        let mut npc_collision = false;
        for row in rows(&files, "tables/looks.toml") {
            let character = row["character"].as_str().unwrap();
            let player = int(&row, "body").is_some_and(|body| body != 0)
                || row.contains_key("face_pattern")
                || row.contains_key("hair_pattern");
            if player {
                assert_eq!(collision(&files, character), None, "player look {character}");
                players.push(character.to_owned());
            } else {
                npc_collision |= collision(&files, character).is_some();
            }
        }
        assert_eq!(players, ["looks/1.cschr"]);
        assert!(npc_collision, "the NPC look keeps its collision part");

        let files = crate::smoke::fixture_files(None).unwrap();
        let looks = characters(&files);
        let races = rows(&files, "tables/races.toml");
        assert!(!races.is_empty());
        for race in &races {
            let character = &looks[&int(race, "looks").unwrap()];
            assert_eq!(collision(&files, character), None, "smoke race look {character}");
            let select = race["select_character"].as_str().unwrap();
            assert_eq!(collision(&files, select), None, "smoke race model {select}");
        }
        let monster = &rows(&files, "tables/npc_templates.toml")[0];
        let character = &looks[&int(monster, "look").unwrap()];
        assert!(
            collision(&files, character).is_some(),
            "the smoke monster's look keeps its collision part"
        );
    }
}
