//! Standing presentation (WKC-030 to WKC-033).

use cs_world::entities::Entity;

use crate::{
    hud::Text,
    m10::{field, profile_str},
};

pub(crate) fn title(text: Text<'_>, entity: &Entity) -> Option<String> {
    let title = entity.standing?.title;
    if title == 0 {
        return None;
    }
    let row = text
        .profile
        .list("wkc.titles")?
        .iter()
        .find(|row| super::integer(row, "title") == Some(i64::from(title)))?;
    let id = field(row, "text").and_then(profile_str)?;
    text.optional_format(id, &[])
}

pub(crate) fn reported(entity: &Entity) -> bool {
    entity.standing.is_some_and(|standing| standing.flags & 1 != 0)
}

/// The server's per-player hostility override (`Standing` bits 3–4, WAR-106, Q-1025): `Some(hostile)` when set.
pub(crate) fn hostility_override(entity: &Entity) -> Option<bool> {
    let flags = entity.standing?.flags;
    (flags & (1 << 3) != 0).then_some(flags & (1 << 4) != 0)
}

pub(crate) fn arena_group(entity: &Entity) -> Option<u8> {
    let flags = entity.standing?.flags;
    (flags & (1 << 1) != 0).then_some((flags >> 2) & 1)
}

#[cfg(test)]
mod tests {
    use cs_profile::{Profile, engine};

    use crate::{
        front::roles::FrontContent,
        hud::plates::mark,
        session::messages::{EntityKind, ServerMessage, SocialTag, SpawnPlayer, Standing},
        world::entities::WorldEntities,
    };

    fn spawn(id: u32, standing: Option<Standing>) -> ServerMessage {
        ServerMessage::EntitySpawn {
            id,
            kind: EntityKind::Player,
            template: 0,
            name: format!("Player {id}"),
            position: [0.0; 3],
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state: 0,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: Some(SpawnPlayer { race: 1, class: 1 }),
            wear: None,
            social: Some(SocialTag {
                clan: None,
                mark: 0,
                room: None,
            }),
            standing,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        }
    }

    // WKC-031 and WKC-033: the client keeps each player's `Standing` from `EntitySpawn` and replaces it with
    // `EntityStanding`; the HUD marks `title:<n>` and `reported` (flag bit 0 only) read it.
    #[test]
    fn t_wkc_031_standing_from_spawn_and_update_drives_title_and_reported_marks() {
        let tables = engine::engine_tables().unwrap();
        let content =
            FrontContent::empty(Profile::defaults(&engine::profile_schema().unwrap(), &tables)).unwrap();
        let mut world = WorldEntities::new(&content.profile, 14);
        world.observe(&spawn(1, None), &content, 0.0);
        world.observe(
            &spawn(
                2,
                Some(Standing {
                    title: 5,
                    flags: 0b10,
                }),
            ),
            &content,
            0.0,
        );
        let marks = |world: &WorldEntities| {
            let own = world.store.get(1).unwrap();
            let other = world.store.get(2).unwrap();
            ["title:5", "title:6", "title:0", "reported", "title:x"].map(|name| mark(other, own, name))
        };
        assert_eq!(marks(&world), [true, false, false, false, false]);
        assert!(!super::reported(world.store.get(2).unwrap()));

        world.observe(
            &ServerMessage::EntityStanding {
                id: 2,
                standing: Standing {
                    title: 6,
                    flags: 0b01,
                },
            },
            &content,
            0.0,
        );
        assert_eq!(marks(&world), [false, true, false, true, false]);
        assert!(super::reported(world.store.get(2).unwrap()));
        assert!(!super::reported(world.store.get(1).unwrap()));
    }
}
