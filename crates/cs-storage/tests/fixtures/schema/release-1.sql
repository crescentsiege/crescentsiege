PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                applied_at INTEGER NOT NULL
            );
INSERT INTO schema_migrations VALUES(1,'m5_accounts_and_characters',1796848296);
INSERT INTO schema_migrations VALUES(2,'m8_inventory',1796848296);
INSERT INTO schema_migrations VALUES(3,'m9_skills',1796848296);
INSERT INTO schema_migrations VALUES(4,'m10_blocks',1796848296);
INSERT INTO schema_migrations VALUES(5,'m10_events',1796848296);
INSERT INTO schema_migrations VALUES(6,'m10_world',1796848296);
INSERT INTO schema_migrations VALUES(7,'m11_clans',1796848296);
INSERT INTO schema_migrations VALUES(8,'m12_war',1796848296);
INSERT INTO schema_migrations VALUES(9,'m11_social',1796848296);
INSERT INTO schema_migrations VALUES(10,'m11_clan_rankings',1796848296);
INSERT INTO schema_migrations VALUES(11,'m11_name_changes',1796848296);
INSERT INTO schema_migrations VALUES(12,'m12_war_points',1796848296);
INSERT INTO schema_migrations VALUES(13,'m13_mall',1796848296);
INSERT INTO schema_migrations VALUES(14,'m13_item_extras',1796848296);
INSERT INTO schema_migrations VALUES(15,'m12_battle_returns',1796848296);
INSERT INTO schema_migrations VALUES(16,'m13_familiars',1796848296);
INSERT INTO schema_migrations VALUES(17,'m12_moderation',1796848296);
INSERT INTO schema_migrations VALUES(18,'m12_rulers',1796848296);
INSERT INTO schema_migrations VALUES(19,'castles',1796848296);
INSERT INTO schema_migrations VALUES(20,'account_address',1796848296);
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    gm_level INTEGER NOT NULL DEFAULT 0 CHECK (gm_level BETWEEN 0 AND 3),
    banned INTEGER NOT NULL DEFAULT 0 CHECK (banned IN (0, 1)),
    ban_until INTEGER,
    ban_reason TEXT,
    created_at INTEGER NOT NULL,
    last_login_at INTEGER
, mall_points INTEGER NOT NULL DEFAULT 0, mall_play_day INTEGER NOT NULL DEFAULT 0, mall_play_today INTEGER NOT NULL DEFAULT 0, last_login_ip TEXT);
INSERT INTO accounts VALUES(1,'Warden','warden','$argon2id$v=19$m=19456,t=1,p=1$RlualOP6T9zphHaHm8zjeA$JBiTsvV8oWfiA7hkljsu7UvNHSDtuqbDjLQGzO/oUUk',3,0,NULL,NULL,1796848296,1796848317,0,0,0,'127.0.0.1');
INSERT INTO accounts VALUES(2,'Ashfall','ashfall','$argon2id$v=19$m=19456,t=1,p=1$CR67uHPhCMb0toHdVn/oTQ$PBo3yRZnT9JAzKz+1KCcWe0eolKQyYoeKBk/n/YqCVQ',0,0,NULL,NULL,1796848297,1796848317,0,0,0,'127.0.0.1');
INSERT INTO accounts VALUES(3,'Fernhill','fernhill','$argon2id$v=19$m=19456,t=1,p=1$KLJAH+rTrs6TNOzbhiXEMA$xV92xP+ddsodW1RJAXZYglL5dqob+1Kob3S8JPl1has',0,0,NULL,NULL,1796848297,1796848317,0,0,0,'127.0.0.1');
INSERT INTO accounts VALUES(4,'Birchway','birchway','$argon2id$v=19$m=19456,t=1,p=1$spYX4AcZiQ1Zcq5Pg5iq8A$i0x+KbwbekAisEUfgfTfFzPfoqdUJfnnF003YzMYaXc',0,0,NULL,NULL,1796848297,1796848309,0,0,0,'127.0.0.1');
INSERT INTO accounts VALUES(5,'Cedarly','cedarly','$argon2id$v=19$m=19456,t=1,p=1$0r4RMvsr8mKwYwgry/H3Aw$YHGDpbzV7/nIHveTN2gi4eHWpNARQiE2jyTYvJUGDNE',0,0,NULL,NULL,1796848297,1796848312,0,0,0,'127.0.0.1');
INSERT INTO accounts VALUES(6,'Exile','exile','$argon2id$v=19$m=19456,t=1,p=1$ibRkarqYqDtcfKkSIo5TVw$HrDkmyn9i/QYWgcIeMd7eZ7TWEyrhlA8Ia1lwWPlAls',0,1,NULL,'fixture ban',1796848297,1796848314,0,0,0,'127.0.0.1');
CREATE TABLE characters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    world INTEGER NOT NULL DEFAULT 0 CHECK (world BETWEEN 0 AND 65535),
    account_id INTEGER REFERENCES accounts(id) ON DELETE RESTRICT,
    slot INTEGER CHECK (slot IS NULL OR slot BETWEEN 0 AND 255),
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 0 AND 255),
    race INTEGER NOT NULL CHECK (race BETWEEN 0 AND 65535),
    class INTEGER NOT NULL CHECK (class BETWEEN 0 AND 65535),
    appearance TEXT NOT NULL DEFAULT '[]',
    level INTEGER NOT NULL DEFAULT 1 CHECK (level BETWEEN 1 AND 65535),
    experience INTEGER NOT NULL DEFAULT 0 CHECK (experience >= 0),
    zone INTEGER NOT NULL DEFAULT 0 CHECK (zone BETWEEN 0 AND 65535),
    pos_x REAL NOT NULL DEFAULT 0.0,
    pos_y REAL NOT NULL DEFAULT 0.0,
    pos_z REAL NOT NULL DEFAULT 0.0,
    heading REAL NOT NULL DEFAULT 0.0,
    hp INTEGER NOT NULL DEFAULT 0 CHECK (hp >= 0),
    mp INTEGER NOT NULL DEFAULT 0 CHECK (mp >= 0),
    stats TEXT NOT NULL DEFAULT '[]',
    money INTEGER NOT NULL DEFAULT 0 CHECK (money >= 0),
    deleted_at INTEGER,
    created_at INTEGER NOT NULL,
    last_saved_at INTEGER NOT NULL
, item_revision INTEGER NOT NULL DEFAULT 0 CHECK (item_revision >= 0), last_death_loss INTEGER NOT NULL DEFAULT 0, last_killer_player INTEGER NOT NULL DEFAULT 0
    CHECK (last_killer_player IN (0, 1)), bind_zone INTEGER CHECK (bind_zone BETWEEN 0 AND 65535), bind_id INTEGER CHECK (bind_id BETWEEN 0 AND 65535), points INTEGER NOT NULL DEFAULT 0, points_month INTEGER NOT NULL DEFAULT 0, title INTEGER NOT NULL DEFAULT 0 CHECK (title BETWEEN 0 AND 65535), standing_flags INTEGER NOT NULL DEFAULT 0 CHECK (standing_flags BETWEEN 0 AND 255), whisper_block INTEGER NOT NULL DEFAULT 0
    CHECK (whisper_block IN (0, 1)), points_month_period INTEGER NOT NULL DEFAULT 0, mall_play_minutes INTEGER NOT NULL DEFAULT 0, sealed_in INTEGER
    CHECK (sealed_in IS NULL OR (account_id IS NULL AND slot IS NULL AND deleted_at IS NULL)));
INSERT INTO characters VALUES(1,1,1,0,'Warden','warden',1,1,1,'[0,1]',30,4110,1,7,0,7,0,121,59,'[{"id":1,"value":7},{"id":4,"value":9}]',1000,NULL,1796848297,1796848326,1,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
INSERT INTO characters VALUES(2,1,2,0,'Ashen','ashen',1,1,1,'[0,1]',12,1644,1,8.5,0,9,0.5,112,56,'[{"id":1,"value":7},{"id":4,"value":9}]',2425,NULL,1796848300,1796848326,3,0,0,1,2,120,45,1,0,0,24324,0,NULL);
INSERT INTO characters VALUES(3,1,2,1,'Ashlyn','ashlyn',1,1,1,'[1,1]',4,548,1,10.5,0,4.5,0.5,100,50,'[{"id":1,"value":7},{"id":4,"value":9}]',150,NULL,1796848300,1796848327,0,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
INSERT INTO characters VALUES(4,1,3,0,'Fern','fern',1,1,1,'[0,1]',11,1507,1,6,0,8.5,0.5,112,56,'[{"id":1,"value":7},{"id":4,"value":9}]',900,NULL,1796848307,1796848327,1,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
INSERT INTO characters VALUES(5,1,4,0,'Birchwood','birchwood',2,2,1,'[0,0]',9,1233,1,9,0,6,0.5,100,50,'[{"id":1,"value":8},{"id":4,"value":9}]',2400,NULL,1796848309,1796848317,0,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
INSERT INTO characters VALUES(6,1,5,0,'Cedarine','cedarine',3,3,2,'[0,0]',15,2055,1,9,0,6,0.5,100,50,'[{"id":1,"value":9},{"id":4,"value":9}]',7700,NULL,1796848312,1796848317,0,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
INSERT INTO characters VALUES(7,1,6,0,'Outcast','outcast',1,1,1,'[0,1]',2,274,1,9,0,6,0.5,100,50,'[{"id":1,"value":7},{"id":4,"value":9}]',10,NULL,1796848314,1796848317,0,0,0,NULL,NULL,0,0,0,0,0,24324,0,NULL);
CREATE TABLE character_name_holds (
    world INTEGER NOT NULL DEFAULT 0 CHECK (world BETWEEN 0 AND 65535),
    name_folded TEXT NOT NULL,
    held_until INTEGER NOT NULL,
    character_id INTEGER,
    PRIMARY KEY (world, name_folded)
);
INSERT INTO character_name_holds VALUES(1,'ashling',1797453127,3);
CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO kv VALUES('item_serial_next:1','40961',1796848317);
CREATE TABLE inventory (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    area INTEGER NOT NULL CHECK (area BETWEEN 0 AND 15),
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    serial INTEGER NOT NULL,
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (character, area, "index")
);
INSERT INTO inventory VALUES(3,0,0,281474976722945,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(3,0,1,281474976722946,1002,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(3,0,2,281474976722947,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(5,0,0,281474976731137,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(6,0,2,281474976735233,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(7,0,0,281474976739329,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(7,0,1,281474976739330,1002,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(7,0,2,281474976739331,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(2,0,0,281474976718849,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(2,0,1,281474976718850,1002,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(2,0,2,281474976718851,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(2,1,0,32769,3001,12,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(2,1,1,32770,3002,1,0,0,4102444800,x'5b5d');
INSERT INTO inventory VALUES(1,0,0,281474976710657,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(1,0,1,281474976710658,1002,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(1,0,2,281474976710659,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(4,0,0,281474976727041,1001,1,40,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(4,0,1,281474976727042,1002,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(4,0,2,281474976727043,2001,1,0,0,NULL,x'5b5d');
INSERT INTO inventory VALUES(4,1,3,32772,3001,20,0,0,NULL,x'5b5d');
CREATE TABLE storage (
    owner_kind INTEGER NOT NULL,
    world INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    serial INTEGER NOT NULL,
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (owner_kind, world, owner, "index")
);
INSERT INTO storage VALUES(0,1,2,0,32771,3001,5,0,0,NULL,x'5b5d');
CREATE TABLE storage_money (
    owner_kind INTEGER NOT NULL,
    world INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    money INTEGER NOT NULL CHECK (money BETWEEN 0 AND 9007199254740991),
    revision INTEGER NOT NULL CHECK (revision > 0),
    PRIMARY KEY (owner_kind, world, owner)
);
INSERT INTO storage_money VALUES(0,1,2,2500,1);
INSERT INTO storage_money VALUES(0,1,3,0,1);
CREATE TABLE service_secrets (
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    service_key TEXT NOT NULL,
    hash TEXT NOT NULL,
    PRIMARY KEY (account, service_key)
);
CREATE TABLE item_log (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    kind TEXT NOT NULL,
    serial INTEGER,
    related_serial INTEGER,
    item INTEGER,
    count INTEGER,
    durability INTEGER,
    state INTEGER,
    from_character INTEGER,
    from_name TEXT,
    from_context TEXT,
    to_character INTEGER,
    to_name TEXT,
    to_context TEXT,
    zone INTEGER NOT NULL,
    money INTEGER NOT NULL CHECK (money >= 0)
);
INSERT INTO item_log VALUES(1,1796848297,'script',281474976710657,NULL,1001,1,40,0,NULL,NULL,NULL,1,'Warden',NULL,0,0);
INSERT INTO item_log VALUES(2,1796848297,'script',281474976710658,NULL,1002,1,0,0,NULL,NULL,NULL,1,'Warden',NULL,0,0);
INSERT INTO item_log VALUES(3,1796848297,'script',281474976710659,NULL,2001,1,0,0,NULL,NULL,NULL,1,'Warden',NULL,0,0);
INSERT INTO item_log VALUES(4,1796848300,'script',281474976718849,NULL,1001,1,40,0,NULL,NULL,NULL,2,'Ashen',NULL,0,0);
INSERT INTO item_log VALUES(5,1796848300,'script',281474976718850,NULL,1002,1,0,0,NULL,NULL,NULL,2,'Ashen',NULL,0,0);
INSERT INTO item_log VALUES(6,1796848300,'script',281474976718851,NULL,2001,1,0,0,NULL,NULL,NULL,2,'Ashen',NULL,0,0);
INSERT INTO item_log VALUES(7,1796848300,'script',281474976722945,NULL,1001,1,40,0,NULL,NULL,NULL,3,'Ashling',NULL,0,0);
INSERT INTO item_log VALUES(8,1796848300,'script',281474976722946,NULL,1002,1,0,0,NULL,NULL,NULL,3,'Ashling',NULL,0,0);
INSERT INTO item_log VALUES(9,1796848300,'script',281474976722947,NULL,2001,1,0,0,NULL,NULL,NULL,3,'Ashling',NULL,0,0);
INSERT INTO item_log VALUES(10,1796848307,'script',281474976727041,NULL,1001,1,40,0,NULL,NULL,NULL,4,'Fern',NULL,0,0);
INSERT INTO item_log VALUES(11,1796848307,'script',281474976727042,NULL,1002,1,0,0,NULL,NULL,NULL,4,'Fern',NULL,0,0);
INSERT INTO item_log VALUES(12,1796848307,'script',281474976727043,NULL,2001,1,0,0,NULL,NULL,NULL,4,'Fern',NULL,0,0);
INSERT INTO item_log VALUES(13,1796848309,'script',281474976731137,NULL,1001,1,40,0,NULL,NULL,NULL,5,'Birchwood',NULL,0,0);
INSERT INTO item_log VALUES(14,1796848312,'script',281474976735233,NULL,2001,1,0,0,NULL,NULL,NULL,6,'Cedarine',NULL,0,0);
INSERT INTO item_log VALUES(15,1796848314,'script',281474976739329,NULL,1001,1,40,0,NULL,NULL,NULL,7,'Outcast',NULL,0,0);
INSERT INTO item_log VALUES(16,1796848314,'script',281474976739330,NULL,1002,1,0,0,NULL,NULL,NULL,7,'Outcast',NULL,0,0);
INSERT INTO item_log VALUES(17,1796848314,'script',281474976739331,NULL,2001,1,0,0,NULL,NULL,NULL,7,'Outcast',NULL,0,0);
INSERT INTO item_log VALUES(18,1796848317,'gm',32769,NULL,3001,15,0,0,NULL,NULL,NULL,2,'Ashen',NULL,1,0);
INSERT INTO item_log VALUES(19,1796848317,'store',32771,NULL,3001,5,0,0,2,'Ashen',NULL,NULL,NULL,'storage:account:1:2',1,2500);
INSERT INTO item_log VALUES(20,1796848317,'mail',281474976747521,32769,3001,3,0,0,2,'Ashen',NULL,4,'Fern',NULL,1,75);
CREATE TABLE skill_points (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    page INTEGER NOT NULL CHECK (page BETWEEN 1 AND 15),
    points INTEGER NOT NULL CHECK (points BETWEEN 0 AND 65535),
    PRIMARY KEY (character, page)
) WITHOUT ROWID;
INSERT INTO skill_points VALUES(5,1,3);
INSERT INTO skill_points VALUES(6,3,6);
CREATE TABLE statuses (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    status INTEGER NOT NULL CHECK (status BETWEEN 1 AND 1023),
    skill INTEGER CHECK (skill BETWEEN 0 AND 4294967295),
    item INTEGER CHECK (item BETWEEN 0 AND 4294967295),
    beneficial INTEGER NOT NULL CHECK (beneficial IN (0, 1)),
    remaining_ms INTEGER CHECK (remaining_ms BETWEEN 0 AND 604800000),
    end_utc INTEGER,
    mods BLOB NOT NULL,
    form INTEGER CHECK (form BETWEEN 0 AND 4294967295),
    source_name TEXT,
    extended INTEGER NOT NULL CHECK (extended IN (0, 1)),
    CHECK (remaining_ms IS NULL OR end_utc IS NULL),
    PRIMARY KEY (character, ordinal)
) WITHOUT ROWID;
CREATE TABLE cooldowns (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
    id INTEGER NOT NULL CHECK (id BETWEEN 0 AND 4294967295 AND (kind = 0 OR id BETWEEN 1 AND 65535)),
    end_utc INTEGER NOT NULL,
    PRIMARY KEY (character, ordinal),
    UNIQUE (character, kind, id)
) WITHOUT ROWID;
CREATE TABLE blocks (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    other INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    added INTEGER NOT NULL,
    PRIMARY KEY (character, other),
    CHECK (character <> other)
);
INSERT INTO blocks VALUES(2,7,1796848317);
CREATE TABLE character_vars (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value INTEGER NOT NULL,
    PRIMARY KEY (character, name)
);
INSERT INTO character_vars VALUES(2,'fixture.visits',4);
CREATE TABLE world_vars (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    name TEXT NOT NULL,
    value INTEGER NOT NULL,
    PRIMARY KEY (world, name)
);
INSERT INTO world_vars VALUES(1,'fixture.gate',3);
CREATE TABLE script_log (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    character INTEGER NOT NULL,
    event INTEGER NOT NULL,
    tag TEXT NOT NULL,
    "values" TEXT NOT NULL
);
INSERT INTO script_log VALUES(1,1796848317,2,7,'fixture.greeting','[1,4]');
CREATE TABLE world_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT INTO world_state VALUES('world.1.clock','{"time":29.456530688999997,"year":1,"month":1,"day":1,"world":null,"zones":{"1":{"preset":1,"intensity":0},"2":{"preset":1,"intensity":0}}}');
CREATE TABLE character_quests (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    quest INTEGER NOT NULL CHECK (quest BETWEEN 0 AND 4294967295),
    status TEXT NOT NULL CHECK (status IN ('available', 'active', 'done', 'ready')),
    step INTEGER NOT NULL CHECK (step BETWEEN 1 AND 32),
    variant INTEGER NOT NULL CHECK (variant BETWEEN 0 AND 15),
    counters TEXT NOT NULL,
    completions INTEGER NOT NULL CHECK (completions BETWEEN 0 AND 4294967295),
    started_at INTEGER,
    completed_at INTEGER,
    PRIMARY KEY (character, quest)
);
INSERT INTO character_quests VALUES(2,101,'done',3,0,'[0,0,0,0]',1,1796844717,1796847717);
INSERT INTO character_quests VALUES(2,102,'active',1,2,'[3,0,7,0]',0,1796848017,NULL);
CREATE TABLE clans (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id BETWEEN 1 AND 4294967295),
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL,
    chief INTEGER NOT NULL,
    tier INTEGER NOT NULL,
    grade INTEGER NOT NULL,
    ranking INTEGER NOT NULL DEFAULT 0,
    points BLOB NOT NULL DEFAULT X'0000000000000000' CHECK (length(points) = 8),
    method INTEGER NOT NULL DEFAULT 0 CHECK (method IN (0, 1)),
    created INTEGER NOT NULL,
    notice TEXT NOT NULL DEFAULT '',
    notice_setter INTEGER,
    notice_time INTEGER,
    symbol_version INTEGER NOT NULL DEFAULT 0,
    symbol_width INTEGER NOT NULL DEFAULT 0,
    symbol_height INTEGER NOT NULL DEFAULT 0,
    symbol_pixels BLOB NOT NULL DEFAULT X'',
    symbol_setter INTEGER,
    symbol_time INTEGER,
    alliance INTEGER NOT NULL DEFAULT 0,
    cloak INTEGER NOT NULL DEFAULT 0,
    cloak_colour INTEGER NOT NULL DEFAULT 0 CHECK (cloak_colour BETWEEN 0 AND 16777215),
    wins INTEGER NOT NULL DEFAULT 0,
    losses INTEGER NOT NULL DEFAULT 0,
    last_transfer INTEGER,
    disbanded INTEGER
);
INSERT INTO clans VALUES(1,1,1,'Lanterns','lanterns',2,1,5,0,x'0000000000000000',0,1796848317,'Meet at the east gate at dusk.',2,1796848317,0,0,0,x'',NULL,NULL,0,0,0,0,0,NULL,NULL);
CREATE TABLE clan_members (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    clan INTEGER NOT NULL REFERENCES clans(id),
    duty INTEGER NOT NULL CHECK (duty BETWEEN 1 AND 254),
    joined INTEGER NOT NULL,
    donated BLOB NOT NULL DEFAULT X'0000000000000000' CHECK (length(donated) = 8),
    last_online INTEGER NOT NULL
);
INSERT INTO clan_members VALUES(2,1,1,1796848317,x'0000000000000000',1796848326);
INSERT INTO clan_members VALUES(4,1,2,1796848317,x'0000000000000000',1796848327);
CREATE TABLE clan_name_holds (
    world INTEGER NOT NULL,
    name_folded TEXT NOT NULL,
    held_until INTEGER NOT NULL,
    PRIMARY KEY (world, name_folded)
);
CREATE TABLE alliances (
    clan INTEGER PRIMARY KEY REFERENCES clans(id),
    alliance INTEGER NOT NULL REFERENCES clans(id),
    joined INTEGER NOT NULL
);
CREATE TABLE clan_wars (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind INTEGER NOT NULL,
    clan_a INTEGER NOT NULL,
    clan_b INTEGER NOT NULL,
    started INTEGER NOT NULL,
    ended INTEGER,
    result INTEGER,
    by_surrender INTEGER NOT NULL DEFAULT 0,
    CHECK (clan_a <> clan_b)
);
CREATE TABLE social_pending (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('clan_removed', 'clan_disbanded', 'clan_chief')),
    clan_name TEXT NOT NULL,
    time INTEGER NOT NULL
);
CREATE TABLE war_instances (
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    state TEXT NOT NULL CHECK (state IN ('closed', 'open', 'closing')),
    opened INTEGER NOT NULL,
    scheduled_end INTEGER,
    closing_started INTEGER,
    next_step INTEGER NOT NULL CHECK (next_step BETWEEN 0 AND 32),
    winner INTEGER,
    counts TEXT NOT NULL,
    owners TEXT NOT NULL,
    captures TEXT NOT NULL,
    commanders TEXT NOT NULL DEFAULT '{}',
    tallies TEXT NOT NULL, progress TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (world, war)
);
INSERT INTO war_instances VALUES(1,9,'closed',1796848321,NULL,1796848322,8,NULL,'{}','{}','{}','{}','{"1":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1},"2":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1},"4":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1}}','{"opening_step":0,"early_end":true,"flags":{},"keepers":{},"losses":{},"crossings":{},"scores":{"1":0,"2":0,"3":0},"decided_by":null,"cleared":false,"waves_started":null,"wave_next_row":0,"wave_remaining":0,"waves_live":0,"waves_clear_eligible":false,"waves_eligibility_lost":false,"reward_snapshot":null,"reward_cursor":0,"presence_ms":{"1":1001,"2":1001,"4":1001},"commanded_at_deadline":false,"siege_holder":null,"siege_challengers":[],"first_zone":null}');
CREATE TABLE war_results (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    opened INTEGER NOT NULL,
    closed INTEGER NOT NULL,
    winner INTEGER,
    cleared INTEGER NOT NULL CHECK (cleared IN (0, 1)),
    counts TEXT NOT NULL,
    captures TEXT NOT NULL,
    scores TEXT NOT NULL,
    top_three TEXT NOT NULL,
    tallies TEXT NOT NULL
);
INSERT INTO war_results VALUES(1,1,9,1796848321,1796848322,NULL,0,'{}','{}','{"1":0,"2":0,"3":0}','{"1":[1,2,4]}','{"1":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1},"2":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1},"4":{"nation":1,"kills":0,"deaths":0,"points":0,"seconds":1}}');
CREATE TABLE friends (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    other INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    added INTEGER NOT NULL,
    PRIMARY KEY (character, other),
    CHECK (character <> other)
);
INSERT INTO friends VALUES(2,4,1796848317);
INSERT INTO friends VALUES(2,1,1796848317);
INSERT INTO friends VALUES(4,2,1796848317);
CREATE TABLE letters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    receiver INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    sender INTEGER REFERENCES characters(id) ON DELETE SET NULL,
    sender_name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('player', 'system', 'notice', 'returned')),
    subject TEXT NOT NULL,
    text TEXT NOT NULL,
    money BLOB NOT NULL CHECK (length(money) = 8),
    serial INTEGER,
    item INTEGER,
    count INTEGER,
    durability INTEGER,
    state INTEGER,
    item_expires INTEGER,
    props BLOB,
    sent INTEGER NOT NULL,
    read INTEGER NOT NULL CHECK (read IN (0, 1)),
    expires INTEGER NOT NULL,
    returned INTEGER NOT NULL CHECK (returned IN (0, 1)),
    pending INTEGER NOT NULL DEFAULT 0 CHECK (pending IN (0, 1))
);
INSERT INTO letters VALUES(1,4,2,'Ashen','player','Potions for the road','Three potions and some coin.',x'000000000000004b',281474976747521,3001,3,0,0,NULL,x'5b5d',1796848317,0,1797453117,0,0);
INSERT INTO letters VALUES(2,2,1,'Warden','player','Welcome','',x'0000000000000000',NULL,NULL,NULL,NULL,NULL,NULL,NULL,1796848317,0,1797453117,0,0);
CREATE TABLE mail_daily (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    sent INTEGER NOT NULL
);
INSERT INTO mail_daily VALUES(1,20796,1);
INSERT INTO mail_daily VALUES(2,20796,1);
CREATE TABLE rankings_state (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    ranking INTEGER NOT NULL CHECK (ranking BETWEEN 0 AND 255),
    computed INTEGER NOT NULL,
    PRIMARY KEY (world, ranking)
);
CREATE TABLE ranking_entries (
    world INTEGER NOT NULL,
    ranking INTEGER NOT NULL,
    partition INTEGER NOT NULL CHECK (partition BETWEEN 0 AND 255),
    place INTEGER NOT NULL CHECK (place BETWEEN 1 AND 1000),
    subject INTEGER NOT NULL CHECK (subject > 0),
    name TEXT NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 0 AND 255),
    clan INTEGER NOT NULL CHECK (clan BETWEEN 0 AND 4294967295),
    score INTEGER NOT NULL,
    change INTEGER NOT NULL,
    PRIMARY KEY (world, ranking, partition, place),
    FOREIGN KEY (world, ranking) REFERENCES rankings_state(world, ranking) ON DELETE CASCADE
);
CREATE TABLE name_changes (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    kind TEXT NOT NULL CHECK (kind IN ('character', 'clan')),
    subject_id INTEGER NOT NULL CHECK (subject_id > 0),
    old_name TEXT NOT NULL,
    new_name TEXT NOT NULL,
    time INTEGER NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('item', 'gm', 'service', 'administrator')),
    actor INTEGER CHECK (actor > 0),
    item_serial INTEGER,
    CHECK ((source = 'administrator') = (actor IS NULL)),
    CHECK ((source = 'item') = (item_serial IS NOT NULL))
);
INSERT INTO name_changes VALUES(1,1,'character',3,'Ashling','Ashlyn',1796848327,'administrator',NULL,NULL);
CREATE TABLE war_months (
    world INTEGER PRIMARY KEY,
    period INTEGER NOT NULL
);
INSERT INTO war_months VALUES(1,24324);
CREATE TABLE mall_purchases (
    account INTEGER NOT NULL REFERENCES accounts(id),
    offer INTEGER NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    PRIMARY KEY (account, offer)
);
CREATE TABLE mall_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    account INTEGER NOT NULL REFERENCES accounts(id),
    character INTEGER REFERENCES characters(id) ON DELETE SET NULL,
    kind TEXT NOT NULL CHECK (kind IN ('buy', 'grant', 'take', 'set', 'play', 'refund')),
    amount INTEGER NOT NULL,
    balance INTEGER NOT NULL,
    offer INTEGER,
    serials TEXT NOT NULL,
    "by" TEXT NOT NULL,
    reason TEXT NOT NULL
);
CREATE TABLE sealed_items (
    serial INTEGER PRIMARY KEY,
    character INTEGER NOT NULL UNIQUE REFERENCES characters(id) ON DELETE RESTRICT
);
CREATE TABLE fortune_draws (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    last_fortune INTEGER NOT NULL CHECK (last_fortune BETWEEN 0 AND 65535),
    last_draw INTEGER NOT NULL,
    PRIMARY KEY (character, day)
);
CREATE TABLE battle_returns (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    conflict INTEGER NOT NULL,
    arena_zone INTEGER NOT NULL CHECK (arena_zone BETWEEN 0 AND 65535),
    origin_zone INTEGER NOT NULL CHECK (origin_zone BETWEEN 0 AND 65535),
    pos_x REAL NOT NULL,
    pos_y REAL NOT NULL,
    pos_z REAL NOT NULL,
    heading REAL NOT NULL,
    PRIMARY KEY (world, character)
);
CREATE TABLE familiars (
    serial INTEGER PRIMARY KEY CHECK (serial <> 0),
    kind INTEGER NOT NULL CHECK (kind BETWEEN 1 AND 65535),
    name TEXT NOT NULL CHECK (length(CAST(name AS BLOB)) BETWEEN 1 AND 32),
    name_key TEXT NOT NULL,
    level INTEGER NOT NULL CHECK (level BETWEEN 1 AND 1000),
    experience INTEGER NOT NULL,
    satiety INTEGER NOT NULL CHECK (satiety BETWEEN 0 AND 10000),
    hp INTEGER NOT NULL CHECK (hp BETWEEN 0 AND 4294967295),
    mp INTEGER NOT NULL CHECK (mp BETWEEN 0 AND 4294967295),
    stance TEXT,
    holder INTEGER REFERENCES characters(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    died_at INTEGER,
    summon_at_login INTEGER NOT NULL DEFAULT 0 CHECK (summon_at_login IN (0, 1))
);
CREATE TABLE familiar_items (
    serial INTEGER NOT NULL REFERENCES familiars(serial) ON DELETE CASCADE,
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    item_serial INTEGER NOT NULL UNIQUE CHECK (item_serial <> 0),
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (serial, "index")
);
CREATE TABLE reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id BETWEEN 1 AND 4294967295),
    world INTEGER NOT NULL,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    reporter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    charge TEXT NOT NULL,
    filed INTEGER NOT NULL,
    cancelled INTEGER NOT NULL DEFAULT 0,
    flag_until INTEGER
);
CREATE TABLE report_cooldowns (
    world INTEGER NOT NULL,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    reporter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    filed INTEGER NOT NULL,
    PRIMARY KEY (world, reporter, target)
);
CREATE TABLE report_votes (
    report INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    voter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    consent INTEGER NOT NULL CHECK (consent IN (0, 1)),
    PRIMARY KEY (report, voter)
);
CREATE TABLE report_flags (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    world INTEGER NOT NULL,
    until INTEGER
);
CREATE TABLE detentions (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    world INTEGER NOT NULL,
    zone INTEGER NOT NULL,
    x REAL NOT NULL,
    y REAL NOT NULL,
    z REAL NOT NULL,
    heading REAL NOT NULL
);
CREATE TABLE arena_escrow (
    world INTEGER NOT NULL,
    room INTEGER NOT NULL,
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    slot INTEGER NOT NULL,
    money INTEGER NOT NULL,
    serial INTEGER UNIQUE,
    item TEXT,
    PRIMARY KEY (world, room, character, slot),
    CHECK ((slot = -1 AND money > 0 AND item IS NULL AND serial IS NULL)
        OR (slot BETWEEN 0 AND 3 AND money = 0 AND item IS NOT NULL AND serial IS NOT NULL))
);
CREATE TABLE nation_state (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 1 AND 255),
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);
CREATE TABLE elections (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);
CREATE TABLE impeachments (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);
CREATE TABLE map_votes (
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    state TEXT NOT NULL,
    PRIMARY KEY (world, war)
);
CREATE TABLE castles (
    world INTEGER NOT NULL,
    castle INTEGER NOT NULL,
    owner INTEGER,
    rates TEXT NOT NULL,
    fee INTEGER NOT NULL,
    collected INTEGER NOT NULL,
    cutoff INTEGER,
    selected INTEGER NOT NULL,
    scheduled_start INTEGER,
    roster TEXT NOT NULL,
    PRIMARY KEY (world, castle)
);
CREATE TABLE siege_applicants (
    world INTEGER NOT NULL,
    castle INTEGER NOT NULL,
    application INTEGER NOT NULL,
    clan INTEGER NOT NULL,
    payer INTEGER NOT NULL,
    chosen INTEGER NOT NULL,
    fee INTEGER NOT NULL,
    PRIMARY KEY (world, castle, application),
    UNIQUE (world, castle, clan),
    FOREIGN KEY (world, castle) REFERENCES castles(world, castle) ON DELETE CASCADE
);
CREATE TABLE cloak_purchases (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL,
    clan INTEGER NOT NULL,
    buyer INTEGER NOT NULL,
    cloak INTEGER NOT NULL,
    colour INTEGER NOT NULL,
    money INTEGER NOT NULL,
    clan_points INTEGER NOT NULL,
    purchased INTEGER NOT NULL
);
PRAGMA writable_schema=ON;
CREATE TABLE IF NOT EXISTS sqlite_sequence(name,seq);
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('accounts',6);
INSERT INTO sqlite_sequence VALUES('characters',7);
INSERT INTO sqlite_sequence VALUES('clans',1);
INSERT INTO sqlite_sequence VALUES('letters',2);
CREATE TRIGGER familiar_inventory_holder AFTER INSERT ON inventory
BEGIN
    UPDATE familiars SET holder = NEW.character WHERE serial = NEW.serial;
END;
CREATE TRIGGER familiar_mail_holder_insert AFTER INSERT ON letters WHEN NEW.serial IS NOT NULL
BEGIN
    UPDATE familiars SET holder = NEW.receiver WHERE serial = NEW.serial;
END;
CREATE TRIGGER familiar_mail_holder_update AFTER UPDATE OF receiver ON letters WHEN NEW.serial IS NOT NULL
BEGIN
    UPDATE familiars SET holder = NEW.receiver WHERE serial = NEW.serial;
END;
CREATE TRIGGER familiar_mail_delete AFTER DELETE ON letters WHEN OLD.serial IS NOT NULL
BEGIN
    DELETE FROM familiars WHERE serial = OLD.serial
        AND NOT EXISTS (SELECT 1 FROM inventory WHERE inventory.serial = OLD.serial);
END;
CREATE UNIQUE INDEX idx_characters_account_world_slot
    ON characters (account_id, world, slot)
    WHERE deleted_at IS NULL AND account_id IS NOT NULL AND slot IS NOT NULL;
CREATE UNIQUE INDEX idx_characters_world_name_folded
    ON characters (world, name_folded)
    WHERE deleted_at IS NULL;
CREATE INDEX idx_characters_deleted_at
    ON characters (deleted_at)
    WHERE deleted_at IS NOT NULL;
CREATE INDEX idx_character_name_holds_until
    ON character_name_holds (held_until);
CREATE UNIQUE INDEX inventory_serial ON inventory (serial);
CREATE UNIQUE INDEX storage_serial ON storage (serial);
CREATE INDEX item_log_time ON item_log (time);
CREATE INDEX item_log_serial ON item_log (serial);
CREATE INDEX item_log_from ON item_log (from_character);
CREATE INDEX item_log_to ON item_log (to_character);
CREATE UNIQUE INDEX item_log_expiry ON item_log (from_character, serial) WHERE kind = 'expire';
CREATE INDEX idx_blocks_other ON blocks (other);
CREATE INDEX idx_script_log_time ON script_log(time);
CREATE UNIQUE INDEX clans_active_name ON clans(world, name_folded) WHERE disbanded IS NULL;
CREATE INDEX clan_members_by_clan ON clan_members(clan, character);
CREATE INDEX alliances_by_leader ON alliances(alliance);
CREATE INDEX social_pending_by_character ON social_pending(character, id);
CREATE INDEX idx_war_results_history ON war_results (world, war, id DESC);
CREATE INDEX idx_friends_other ON friends (other);
CREATE INDEX idx_letters_receiver ON letters (receiver, pending, sent, id);
CREATE INDEX idx_letters_expires ON letters (expires);
CREATE UNIQUE INDEX idx_letters_serial ON letters (serial) WHERE serial IS NOT NULL;
CREATE INDEX name_changes_subject
    ON name_changes (world, kind, subject_id, id DESC);
CREATE INDEX mall_log_time ON mall_log(time);
CREATE UNIQUE INDEX characters_sealed_in ON characters (sealed_in)
    WHERE sealed_in IS NOT NULL;
CREATE INDEX fortune_draws_day ON fortune_draws (day);
CREATE INDEX familiars_holder ON familiars (holder);
CREATE INDEX familiars_name_key ON familiars (name_key);
CREATE INDEX reports_world_filed ON reports(world, filed DESC, id DESC);
CREATE INDEX report_cooldowns_expiry ON report_cooldowns(world, filed);
CREATE INDEX report_flags_expiry ON report_flags(world, until);
CREATE INDEX detentions_world ON detentions(world);
CREATE UNIQUE INDEX arena_bet_slot ON arena_escrow(world, room, slot) WHERE slot >= 0;
PRAGMA writable_schema=OFF;
PRAGMA user_version=20;
COMMIT;
