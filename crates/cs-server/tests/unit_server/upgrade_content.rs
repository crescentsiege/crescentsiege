//! The content of the schema fixture realm (`crates/cs-storage/tests/fixtures/schema/`): the
//! synthetic package with three nations, a race for each, two classes, starting equipment, a
//! stackable and an expiring item, three skill pages, the social settings and one war. The
//! skill pages came after release 1 was made (see the fixture's README). The release that wrote a
//! fixture and the upgrade test both build their content from this file, so the items, classes
//! and zones the fixture's rows name exist on both sides. Change it only by adding rows.

use super::release::Content;

/// The item IDs the fixture's rows hold.
pub const SWORD: u32 = 1001;
pub const SHIELD: u32 = 1002;
pub const COAT: u32 = 2001;
pub const POTION: u32 = 3001;
pub const LANTERN: u32 = 3002;

const ITEMS: &str = "
[[row]]
id = 1001
name = 'item.fixture_sword'
slots = [0]
durability_max = 40
[[row]]
id = 1002
name = 'item.fixture_shield'
slots = [1]
[[row]]
id = 2001
name = 'item.fixture_coat'
slots = [2]
[[row]]
id = 3001
name = 'item.fixture_potion'
weight = 1
stack_max = 20
[[row]]
id = 3002
name = 'item.fixture_lantern'
lifetime = 2592000
";

/// The skill pages the fixture's rows hold points on: pages 1 and 2 for class 1 and page 3 for
/// class 2. A page with no row holds 0 (SKS-021), so the server drops stored points on any other
/// page when the character enters the world.
const SKILL_PAGES: &str = "
[[row]]
id = 1
key = 'page.fixture_one'
classes = [1]
[[row]]
id = 2
key = 'page.fixture_two'
classes = [1]
[[row]]
id = 3
key = 'page.fixture_three'
classes = [2]
";

const SOCIAL: &str = "
[friends]
interval = 0
[mail]
money_max = 100000
";

const WARS: &str = "
[[war]]
id = 9
name = 'war.fixture'
zones = [1]
";

pub fn fixture_content() -> Content {
    Content::new()
        .part("characters", "slots = 3\n")
        .part("social", SOCIAL)
        .part("war", WARS)
        .file(
            "profile/looks.toml",
            "part_slots = ['hands', 'upper', 'face', 'lower', 'feet']\n\
             plug_slots = ['right_hand', 'back', 'mantle']\n",
        )
        .file(
            "tables/nations.toml",
            "[[row]]\nid = 1\nname = 'nation.one'\n[[row]]\nid = 2\nname = 'nation.two'\n\
             [[row]]\nid = 3\nname = 'nation.three'\n",
        )
        .file(
            "tables/races.toml",
            "[[row]]\nid = 1\nnation = 1\nname = 'race.one'\ndefault_class = 1\nlooks = 0\n\
             face_count = 2\nhair_count = 2\n\
             [[row]]\nid = 2\nnation = 2\nname = 'race.two'\ndefault_class = 1\nlooks = 0\n\
             [[row]]\nid = 3\nnation = 3\nname = 'race.three'\ndefault_class = 2\nlooks = 0\n",
        )
        .file(
            "tables/classes.toml",
            "[[row]]\nid = 1\nname = 'class.one'\ncreate_slot = 1\nfavoured = [1]\n\
             [[row]]\nid = 2\nname = 'class.two'\ncreate_slot = 2\nfavoured = [1]\n",
        )
        .file(
            "tables/creation_stats.toml",
            "[[row]]\nid = 1\nname = 'stat.power'\nui_key = 'power'\norder = 0\n\
             [[row]]\nid = 4\nname = 'stat.focus'\nui_key = 'focus'\norder = 1\n",
        )
        .file(
            "tables/creation_stat_limits.toml",
            "[[row]]\nid = 1\nmin_points = 1\nmax_points = 2\n",
        )
        .file(
            "tables/creation.toml",
            "[[row]]\nid = 1\nrace = 1\nclass = 1\nbase = [5, 8]\npoints = 3\nright_hand = 1001\n\
             left_hand = 1002\nparts = [0, 2001]\n\
             [[row]]\nid = 2\nrace = 2\nclass = 1\nbase = [6, 8]\npoints = 3\nright_hand = 1001\n\
             left_hand = 0\nparts = []\n\
             [[row]]\nid = 3\nrace = 3\nclass = 2\nbase = [7, 8]\npoints = 3\nright_hand = 0\n\
             left_hand = 0\nparts = [0, 2001]\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 1\nkey = 'power'\nbonus = 3\n[[row]]\nid = 3\nkey = 'power_bonus'\n\
             [[row]]\nid = 4\nkey = 'focus'\n[[row]]\nid = 9\nkey = 'attack'\n",
        )
        .file(
            "tables/equipment_slots.toml",
            "[[row]]\nid = 0\nkey = 'right_hand'\nrole = 'right_hand'\n\
             [[row]]\nid = 1\nkey = 'left_hand'\nrole = 'left_hand'\n\
             [[row]]\nid = 2\nkey = 'chest'\nrole = 'body'\npart_slot = 'upper'\n",
        )
        .file("tables/items.toml", ITEMS)
        .file("tables/skill_pages.toml", SKILL_PAGES)
}
