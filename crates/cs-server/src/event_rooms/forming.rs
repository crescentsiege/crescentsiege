//! ROM-013: forming a bracket's rooms at the end of its sign-up, as pure functions of the list.

use cs_proto::WkcCode;
use cs_storage::CharId;

/// One player on a sign-up list, in sign-up order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) character: CharId,
    pub(crate) nation: u8,
    /// The party it signed up with (`squad`: a leader's join signs up its whole party), if any.
    pub(crate) party: Option<u32>,
}

/// What forming gives: the rooms, each its players in room order, and those left out with their code.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Formed {
    pub(crate) rooms: Vec<Vec<Entry>>,
    pub(crate) left: Vec<(CharId, WkcCode)>,
}

/// ROM-013 `teams`: with a and b the two nations' counts, R the free rooms and
/// k = min(R, ⌈max(a, b) ÷ team_max⌉), lowered until both a and b are at least k × team_min (`solo`: team_min is
/// ignored, ROM-041 `room form solo`); k = 0 cancels the bracket (`too_few`). Player i (from 0) of a nation goes to
/// room i mod k; a room holds at most team_max of a nation, and the rest get `full`.
pub(crate) fn teams(
    nations: [u8; 2],
    list: &[Entry],
    free_rooms: u16,
    team_min: u16,
    team_max: u16,
    solo: bool,
) -> Formed {
    let team_max = usize::from(team_max.max(1));
    let team_min = if solo { 0 } else { usize::from(team_min) };
    let side = |nation: u8| -> Vec<Entry> {
        list.iter()
            .copied()
            .filter(|entry| entry.nation == nation)
            .collect()
    };
    let (first, second) = (side(nations[0]), side(nations[1]));
    let (a, b) = (first.len(), second.len());
    let mut k = usize::from(free_rooms).min(a.max(b).div_ceil(team_max));
    while k > 0 && (a < k * team_min.max(1) || b < k * team_min.max(1)) {
        k -= 1;
    }
    let mut formed = Formed::default();
    let stray = list
        .iter()
        .filter(|entry| !nations.contains(&entry.nation))
        .map(|entry| (entry.character, WkcCode::OtherNation));
    if k == 0 {
        let code = if free_rooms == 0 {
            WkcCode::Full
        } else {
            WkcCode::TooFew
        };
        formed.left = first
            .iter()
            .chain(&second)
            .map(|entry| (entry.character, code))
            .chain(stray)
            .collect();
        return formed;
    }
    formed.rooms = vec![Vec::new(); k];
    for team in [&first, &second] {
        for (index, entry) in team.iter().enumerate() {
            if index < k * team_max {
                if let Some(room) = formed.rooms.get_mut(index % k) {
                    room.push(*entry);
                }
            } else {
                formed.left.push((entry.character, WkcCode::Full));
            }
        }
    }
    formed.left.extend(stray);
    formed
}

/// ROM-013 `squad`: whole parties first, each to a room of its own, filled from single players in order up to
/// team_max; the remaining single players fill further rooms; a group below team_min is cancelled (`too_few`), and
/// groups beyond the free rooms get `full`.
pub(crate) fn squads(list: &[Entry], free_rooms: u16, team_min: u16, team_max: u16, solo: bool) -> Formed {
    let team_max = usize::from(team_max.max(1));
    let team_min = if solo { 1 } else { usize::from(team_min.max(1)) };
    let mut parties: Vec<(u32, Vec<Entry>)> = Vec::new();
    let mut singles = std::collections::VecDeque::new();
    for entry in list {
        match entry.party {
            Some(party) => match parties.iter_mut().find(|(id, _)| *id == party) {
                Some((_, members)) => members.push(*entry),
                None => parties.push((party, vec![*entry])),
            },
            None => singles.push_back(*entry),
        }
    }
    let mut groups: Vec<Vec<Entry>> = Vec::new();
    for (_, mut members) in parties {
        members.truncate(team_max);
        while members.len() < team_max {
            let Some(single) = singles.pop_front() else { break };
            members.push(single);
        }
        groups.push(members);
    }
    while !singles.is_empty() {
        let take = singles.len().min(team_max);
        groups.push(singles.drain(..take).collect());
    }
    let mut formed = Formed::default();
    for group in groups {
        if group.len() < team_min {
            formed
                .left
                .extend(group.iter().map(|entry| (entry.character, WkcCode::TooFew)));
        } else if formed.rooms.len() >= usize::from(free_rooms) {
            formed
                .left
                .extend(group.iter().map(|entry| (entry.character, WkcCode::Full)));
        } else {
            formed.rooms.push(group);
        }
    }
    formed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(a: usize, b: usize) -> Vec<Entry> {
        (0..a)
            .map(|i| (i, 1))
            .chain((0..b).map(|i| (100 + i, 2)))
            .map(|(id, nation)| Entry {
                character: CharId(id as u64),
                nation,
                party: None,
            })
            .collect()
    }

    fn sizes(formed: &Formed, nation: u8) -> Vec<usize> {
        formed
            .rooms
            .iter()
            .map(|room| room.iter().filter(|entry| entry.nation == nation).count())
            .collect()
    }

    fn codes(formed: &Formed, code: WkcCode) -> usize {
        formed.left.iter().filter(|(_, left)| *left == code).count()
    }

    /// T-ROM-02 (ROM-013): team_min 2, team_max 4. 9 against 5 form 2 rooms (k lowered from 3): 4 and 4 of the nine
    /// (one gets `full`) against 3 and 2; 9 against 3 form 1 room of 4 against 3 and five get `full`; 9 against 1
    /// cancels with `too_few`.
    #[test]
    fn t_rom_02_teams_form_by_the_k_formula() {
        let formed = teams([1, 2], &list(9, 5), 20, 2, 4, false);
        assert_eq!((sizes(&formed, 1), sizes(&formed, 2)), (vec![4, 4], vec![3, 2]));
        assert_eq!((codes(&formed, WkcCode::Full), formed.left.len()), (1, 1));
        let formed = teams([1, 2], &list(9, 3), 20, 2, 4, false);
        assert_eq!((sizes(&formed, 1), sizes(&formed, 2)), (vec![4], vec![3]));
        assert_eq!(codes(&formed, WkcCode::Full), 5);
        let formed = teams([1, 2], &list(9, 1), 20, 2, 4, false);
        assert!(formed.rooms.is_empty());
        assert_eq!(codes(&formed, WkcCode::TooFew), 10);
    }

    /// ROM-013: player i of a nation goes to room i mod k, in sign-up order; the free rooms cap k; `solo` ignores
    /// team_min (ROM-041); no free room at all leaves everyone `full`.
    #[test]
    fn rom_013_teams_follow_sign_up_order_free_rooms_and_solo() {
        let formed = teams([1, 2], &list(5, 5), 20, 1, 2, false);
        assert_eq!(formed.rooms.len(), 3);
        assert_eq!(
            formed.rooms[0]
                .iter()
                .map(|entry| entry.character.0)
                .collect::<Vec<_>>(),
            [0, 3, 100, 103]
        );
        let formed = teams([1, 2], &list(8, 8), 1, 1, 4, false);
        assert_eq!((formed.rooms.len(), codes(&formed, WkcCode::Full)), (1, 8));
        let formed = teams([1, 2], &list(1, 0), 20, 2, 4, true);
        assert!(formed.rooms.is_empty(), "solo still needs both nations");
        let formed = teams([1, 2], &list(1, 1), 20, 2, 4, true);
        assert_eq!(formed.rooms.len(), 1);
        let formed = teams([1, 2], &list(4, 4), 0, 1, 4, false);
        assert_eq!(codes(&formed, WkcCode::Full), 8);
    }

    /// ROM-013 `squad`: parties first, each in a room of its own filled from singles up to team_max; the other singles
    /// fill further rooms; a group below team_min is cancelled (`too_few`); groups beyond the free rooms are `full`.
    #[test]
    fn rom_013_squads_keep_parties_and_fill_from_singles() {
        let entry = |id: u64, party: Option<u32>| Entry {
            character: CharId(id),
            nation: 1,
            party,
        };
        let list = [
            entry(1, None),
            entry(2, Some(7)),
            entry(3, Some(7)),
            entry(4, None),
            entry(5, None),
            entry(6, None),
            entry(7, Some(9)),
            entry(8, None),
        ];
        let formed = squads(&list, 20, 2, 4, false);
        let ids: Vec<Vec<u64>> = formed
            .rooms
            .iter()
            .map(|room| room.iter().map(|entry| entry.character.0).collect())
            .collect();
        assert_eq!(ids, [vec![2, 3, 1, 4], vec![7, 5, 6, 8]]);
        assert!(formed.left.is_empty());
        let formed = squads(&list[..5], 20, 3, 4, false);
        assert_eq!(formed.rooms.len(), 1);
        assert_eq!(codes(&formed, WkcCode::TooFew), 1);
        let formed = squads(&list, 1, 2, 4, false);
        assert_eq!((formed.rooms.len(), codes(&formed, WkcCode::Full)), (1, 4));
        let formed = squads(&list[..1], 20, 4, 4, true);
        assert_eq!(formed.rooms.len(), 1, "solo forms a room of one");
    }
}
