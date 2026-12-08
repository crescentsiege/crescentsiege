//! ZON-062 on the server (Q-1604): the area codes at a point are the client zone's `AREA` codes
//! in file order, then the codes of the server zone file's `[[area]]` rows (ZON-101) in file
//! order. Repeated codes are kept.

use cs_formats::{
    zone::{Area, Rect},
    zone_server::ServerArea,
};

/// Most codes a rule's entity view carries in `areas` (WLD-110).
pub(crate) const VIEW_AREAS_MAX: usize = 64;

/// The two area lists of one zone.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ZoneAreas<'a> {
    client: &'a [Area],
    server: &'a [ServerArea],
}

impl<'a> ZoneAreas<'a> {
    pub(crate) fn new(client: &'a [Area], server: &'a [ServerArea]) -> Self {
        Self { client, server }
    }

    /// The client zone's areas alone.
    #[cfg(test)]
    pub(crate) fn client(client: &'a [Area]) -> Self {
        Self { client, server: &[] }
    }

    /// The codes of every area containing the horizontal point (x, z).
    pub(crate) fn codes(self, point: [f32; 2]) -> impl Iterator<Item = u16> + 'a {
        cs_world::zone::area_codes(self.client, point).chain(
            self.server
                .iter()
                .filter(move |area| {
                    // Containment as the client zone's rectangles (specs/17 §3.5).
                    let [min_x, min_z, max_x, max_z] = area.rect;
                    Rect {
                        min: [min_x, min_z],
                        max: [max_x, max_z],
                    }
                    .contains(point)
                })
                .map(|area| area.code),
        )
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::zone::{AreaAction, AreaShape};

    use super::*;

    fn client(code: u16, rect: [f32; 4]) -> Area {
        let [min_x, min_z, max_x, max_z] = rect;
        Area {
            shape: AreaShape::Rectangle(Rect {
                min: [min_x, min_z],
                max: [max_x, max_z],
            }),
            action: AreaAction::None,
            code,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        }
    }

    fn server(code: u16, rect: [f32; 4]) -> ServerArea {
        ServerArea { code, rect }
    }

    /// ZON-062 (Q-1604): client codes first, then server codes in file order, repeats kept;
    /// rectangle edges are inside.
    #[test]
    fn zon_062_q_1604_server_codes_follow_client_codes_in_file_order() {
        let clients = [
            client(7, [0.0, 0.0, 10.0, 10.0]),
            client(8, [20.0, 20.0, 30.0, 30.0]),
        ];
        let servers = [
            server(9002, [5.0, 5.0, 6.0, 6.0]),
            server(9001, [0.0, 0.0, 10.0, 10.0]),
            server(7, [4.0, 4.0, 5.0, 5.0]),
        ];
        let areas = ZoneAreas::new(&clients, &servers);
        assert_eq!(areas.codes([5.0, 5.0]).collect::<Vec<_>>(), [7, 9002, 9001, 7]);
        assert_eq!(areas.codes([10.0, 0.0]).collect::<Vec<_>>(), [7, 9001]);
        assert_eq!(areas.codes([10.01, 0.0]).count(), 0);
        assert_eq!(
            ZoneAreas::client(&clients).codes([5.0, 5.0]).collect::<Vec<_>>(),
            [7]
        );
    }
}
