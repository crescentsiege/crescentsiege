use super::*;

fn registry(max: usize, open_per_second: u32) -> Registry<u8> {
    Registry::new(Settings {
        max,
        empty: Duration::from_secs(60),
        open_per_second,
    })
}

/// ROM-003: the lowest free number is used, a closed room's number is free again, and the world holds at most
/// `room_events.max` rooms.
#[test]
fn rom_003_rooms_take_the_lowest_free_number_up_to_the_world_maximum() {
    let rooms = registry(3, 4);
    assert_eq!(rooms.request_open(21, 2), Ok(ZoneKey::new(21, 1)));
    assert_eq!(rooms.request_open(21, 2), Ok(ZoneKey::new(21, 2)));
    assert_eq!(rooms.request_open(21, 2), Err(RoomError::NoNumber));
    assert_eq!(rooms.request_open(22, 20), Ok(ZoneKey::new(22, 1)));
    assert_eq!(rooms.request_open(23, 20), Err(RoomError::Full));
    rooms.failed(ZoneKey::new(21, 1));
    assert_eq!(rooms.request_open(21, 2), Ok(ZoneKey::new(21, 1)));
    assert_eq!(
        rooms.request_number(ZoneKey::new(22, 1), 20),
        Err(RoomError::Taken)
    );
    assert_eq!(
        rooms.request_number(ZoneKey::new(22, 21), 20),
        Err(RoomError::OutOfRange)
    );
}

/// ROM-003 (ARCH-081): at most `room_events.open_per_second` rooms start in any second of the world clock, in the
/// order they were asked for.
#[tokio::test(start_paused = true)]
async fn rom_003_opening_spends_at_most_open_per_second() {
    let rooms = registry(60, 4);
    let keys: Vec<_> = (0..10).map(|_| rooms.request_open(21, 60).unwrap()).collect();
    let start = Instant::now();
    assert_eq!(rooms.due_starts(start), keys[0..4]);
    assert!(rooms.due_starts(start + Duration::from_millis(999)).is_empty());
    assert_eq!(rooms.due_starts(start + Duration::from_secs(1)), keys[4..8]);
    assert_eq!(rooms.due_starts(start + Duration::from_secs(2)), keys[8..10]);
    assert!(rooms.due_starts(start + Duration::from_secs(3)).is_empty());
}

/// ROM-003: a room closed while it was still queued never starts; a room that never reported ready frees its
/// number when it fails (ROM-006).
#[tokio::test(start_paused = true)]
async fn rom_003_a_room_closed_before_its_turn_never_starts() {
    let rooms = registry(60, 4);
    let first = rooms.request_open(21, 20).unwrap();
    let second = rooms.request_open(21, 20).unwrap();
    assert!(rooms.begin_close(first).is_none());
    assert_eq!(rooms.due_starts(Instant::now()), vec![second]);
    assert!(rooms.exited(first));
    rooms.failed(second);
    assert!(!rooms.is_open(second));
    assert_eq!(rooms.request_open(21, 20), Ok(first));
}

/// ROM-003: a ready room with nobody in it and nobody on the way in closes after `room_events.empty_seconds`.
#[tokio::test(start_paused = true)]
async fn rom_003_an_empty_room_closes_after_empty_seconds() {
    let rooms = registry(60, 4);
    let key = rooms.request_open(21, 20).unwrap();
    let start = Instant::now();
    assert_eq!(rooms.due_starts(start), vec![key]);
    assert!(rooms.ready(key, 7, start));
    assert_eq!(rooms.handle(key), Some(7));
    let occupied = BTreeMap::from([(key, 1)]);
    assert!(
        rooms
            .empty_rooms(start + Duration::from_secs(120), &occupied)
            .is_empty()
    );
    let empty = BTreeMap::new();
    assert!(
        rooms
            .empty_rooms(start + Duration::from_secs(121), &empty)
            .is_empty()
    );
    assert!(
        rooms
            .empty_rooms(start + Duration::from_secs(180), &empty)
            .is_empty()
    );
    assert_eq!(
        rooms.empty_rooms(start + Duration::from_secs(181), &empty),
        vec![key]
    );
    assert!(rooms.begin_close(key).is_some());
    assert!(rooms.exited(key), "a closed room's end is no failure");
}

/// SVD-010: a zone whose server file has a `room = 2` row and that no event names is reported once, with its rows and
/// copies; an event's zone and a zone without room rows are not.
#[test]
fn svd_010_room_spawns_no_event_names_are_reported_per_zone() {
    let file = |rows: &str| {
        cs_formats::zone_server::ZoneServer::from_slice(
            format!("format = 1\nstart = {{ position = [4.0, 0.0, 4.0], heading = 0.0 }}\n{rows}").as_bytes(),
        )
        .unwrap()
    };
    let spawn = |room: u16, count: u16| {
        format!("[[spawn]]\ntemplate = 1\nposition = [5.0, 0.0, 5.0]\ncount = {count}\nroom = {room}\n")
    };
    let grouped = file(&format!("{}{}{}", spawn(0, 3), spawn(2, 4), spawn(5, 2)));
    let plain = file(&spawn(0, 1));
    let zones = [
        (21, grouped.spawns.as_slice()),
        (22, plain.spawns.as_slice()),
        (23, grouped.spawns.as_slice()),
    ];
    assert_eq!(unused_room_spawns(zones, &BTreeSet::from([23])), [(21, 2, 6)]);
    assert!(unused_room_spawns(zones, &BTreeSet::from([21, 23])).is_empty());
}
