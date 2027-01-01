//! Parse the bounded GM command line after its caller's level has been checked.

pub(super) const MAX_LINE_BYTES: usize = 256;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Help,
    Where,
    Goto,
    Summon,
    Zone,
    Spawn,
    Kill,
    Heal,
    Hold,
    Unhold,
    Immortal,
    Weaken,
    Level,
    Experience,
    SkillPoints,
    StatPoints,
    SkillReset,
    StatReset,
    Status,
    Unstatus,
    Cooldowns,
    Cast,
    Class,
    Speed,
    Equip,
    Give,
    Take,
    Money,
    MallPoints,
    MallGive,
    Inventory,
    Durability,
    State,
    DropTest,
    Drop,
    ItemLog,
    Familiar,
    FamiliarLevel,
    FamiliarFeed,
    FamiliarMake,
    Castle,
    Room,
    CompanionDismiss,
    Showcase,
    Fortune,
    Sealed,
    Stalls,
    Stall,
    Time,
    Clock,
    Bind,
    Schedule,
    Var,
    WorldVar,
    Event,
    Release,
    Quests,
    Quest,
    QuestCount,
    Party,
    PartyKick,
    PartyDisband,
    Weather,
    Notice,
    Kick,
    Mute,
    Ban,
    Unban,
    Invisible,
    Shutdown,
}

pub(super) const COMMANDS: &[(&str, u8, Kind)] = &[
    ("help", 1, Kind::Help),
    ("where", 1, Kind::Where),
    ("goto", 2, Kind::Goto),
    ("summon", 2, Kind::Summon),
    ("zone", 2, Kind::Zone),
    ("spawn", 2, Kind::Spawn),
    ("kill", 2, Kind::Kill),
    ("heal", 2, Kind::Heal),
    ("hold", 2, Kind::Hold),
    ("unhold", 2, Kind::Unhold),
    ("immortal", 2, Kind::Immortal),
    ("weaken", 2, Kind::Weaken),
    ("level", 2, Kind::Level),
    ("exp", 2, Kind::Experience),
    ("skillpoints", 2, Kind::SkillPoints),
    ("statpoints", 2, Kind::StatPoints),
    ("skillreset", 2, Kind::SkillReset),
    ("statreset", 2, Kind::StatReset),
    ("status", 2, Kind::Status),
    ("unstatus", 2, Kind::Unstatus),
    ("cooldowns", 2, Kind::Cooldowns),
    ("cast", 3, Kind::Cast),
    ("class", 3, Kind::Class),
    ("speed", 2, Kind::Speed),
    ("equip", 2, Kind::Equip),
    ("give", 2, Kind::Give),
    ("take", 2, Kind::Take),
    ("money", 2, Kind::Money),
    ("mallpoints", 1, Kind::MallPoints),
    ("mallgive", 3, Kind::MallGive),
    ("inventory", 1, Kind::Inventory),
    ("durability", 2, Kind::Durability),
    ("state", 2, Kind::State),
    ("droptest", 2, Kind::DropTest),
    ("drop", 3, Kind::Drop),
    ("itemlog", 2, Kind::ItemLog),
    ("familiar", 1, Kind::Familiar),
    ("familiarlevel", 2, Kind::FamiliarLevel),
    ("familiarfeed", 2, Kind::FamiliarFeed),
    ("familiarmake", 3, Kind::FamiliarMake),
    ("castle", 3, Kind::Castle),
    ("room", 1, Kind::Room),
    ("companiondismiss", 2, Kind::CompanionDismiss),
    ("showcase", 2, Kind::Showcase),
    ("fortune", 2, Kind::Fortune),
    ("sealed", 2, Kind::Sealed),
    ("stalls", 1, Kind::Stalls),
    ("stall", 2, Kind::Stall),
    ("time", 2, Kind::Time),
    ("clock", 2, Kind::Clock),
    ("bind", 2, Kind::Bind),
    ("schedule", 3, Kind::Schedule),
    ("var", 2, Kind::Var),
    ("worldvar", 2, Kind::WorldVar),
    ("event", 2, Kind::Event),
    ("release", 2, Kind::Release),
    ("quests", 1, Kind::Quests),
    ("quest", 2, Kind::Quest),
    ("questcount", 2, Kind::QuestCount),
    ("party", 1, Kind::Party),
    ("partykick", 2, Kind::PartyKick),
    ("partydisband", 2, Kind::PartyDisband),
    ("weather", 2, Kind::Weather),
    ("notice", 2, Kind::Notice),
    ("kick", 2, Kind::Kick),
    ("mute", 2, Kind::Mute),
    ("ban", 3, Kind::Ban),
    ("unban", 3, Kind::Unban),
    ("invisible", 2, Kind::Invisible),
    ("shutdown", 3, Kind::Shutdown),
];

#[derive(Debug, PartialEq)]
pub(super) enum Command<'a> {
    Help,
    Familiar(Option<&'a str>),
    FamiliarLevel(u16, Option<&'a str>),
    FamiliarFeed(u16, Option<&'a str>),
    FamiliarMake(&'a str, &'a str, Option<&'a str>),
    CastleOwner(u8, &'a str),
    /// ROM-041 `room list` (level 1).
    RoomList,
    /// ROM-041 `room enter <zone> <room>` (level 2): as an onlooker in no team.
    RoomEnter(u16, u16),
    /// ROM-041 `room end <zone> <room> [nation]` (level 3).
    RoomEnd(u16, u16, Option<u8>),
    /// ROM-041 `room start <event> [seconds]` (level 3): a sign-up of that length.
    RoomStart(u16, Option<u32>),
    /// ROM-041 `room form <event> [solo]` (level 3): ends the sign-up now; `solo` ignores `team_min`.
    RoomForm(u16, bool),
    CompanionDismiss(Option<&'a str>),
    Stalls,
    StallClose(&'a str),
    Where(Option<&'a str>),
    GotoName(&'a str),
    GotoPoint {
        zone: u16,
        x: f32,
        z: f32,
    },
    Summon(&'a str),
    Zone(u16),
    Spawn(u32, u16),
    Kill(Option<&'a str>),
    Heal(Option<&'a str>),
    /// GM-002 `hold` (true) / `unhold` (false) on the caller's selected NPC (Q-1779).
    Hold(bool),
    /// GM-002 `immortal [on|off] [name]` (Q-1779): the state to set, none to answer it.
    Immortal(Option<bool>, Option<&'a str>),
    /// GM-002 `weaken <percent>` (Q-1791): the damage percent (0–1000) for the caller's selected
    /// NPC; 100 ends it.
    Weaken(u16),
    Level(u16, Option<&'a str>),
    Experience(i32, Option<&'a str>),
    SkillPoints(u16, Option<&'a str>),
    StatPoints(u16, Option<&'a str>),
    SkillReset(Option<&'a str>),
    StatReset(Option<&'a str>),
    Status(&'a str, f64, Option<&'a str>),
    Unstatus(Option<&'a str>, Option<&'a str>),
    Cooldowns(Option<&'a str>),
    Cast(u32, Option<&'a str>),
    Class(u16, Option<&'a str>),
    Speed(f32),
    Equip(&'a str, u32, Option<&'a str>),
    Give(u32, u32, Option<&'a str>),
    Take(u32, u32, Option<&'a str>),
    Money(Money, Option<&'a str>),
    MallPoints(Option<Money>, Option<&'a str>),
    MallGive(u32, Option<&'a str>),
    Inventory(Option<&'a str>),
    Durability(&'a str, u32, Option<&'a str>),
    State(u8, u16, &'a str, Option<&'a str>),
    DropTest(u32, u32),
    Drop(u32),
    /// GM-010: a name or serial, the row count, and `--since <time>` as typed.
    ItemLog(&'a str, u16, Option<&'a str>),
    Showcase(u32, Option<&'a str>),
    FortuneReset(Option<&'a str>),
    SealedList,
    SealedRestore(u64, &'a str, u8),
    Time(f64),
    Clock(Option<[u16; 5]>),
    Bind(Option<u16>, Option<&'a str>),
    Schedule(u16),
    Var(&'a str, Option<i64>, Option<&'a str>),
    WorldVar(&'a str, Option<i64>),
    Event(u32, Option<&'a str>),
    EventMarks(u16),
    Release(&'a str),
    Quests(Option<&'a str>),
    Quest(u32, &'static str, Option<u8>, Option<&'a str>),
    QuestCount(u32, u8, u32, Option<&'a str>),
    Party(Option<&'a str>),
    PartyKick(&'a str),
    PartyDisband(&'a str),
    Weather(u8, u8),
    Notice(&'a str),
    Kick(&'a str, Option<&'a str>),
    Mute(&'a str, u32, Option<&'a str>),
    /// GM-010: the character, the ban's length in seconds (none: until unbanned), the reason.
    Ban(&'a str, Option<u64>, Option<&'a str>),
    Unban(&'a str),
    Invisible(bool),
    Shutdown(u32),
    Social(Social<'a>),
}

#[derive(Clone, Copy)]
enum SocialKind {
    Info,
    RenameClan,
    Chief,
    Duty,
    Add,
    Remove,
    Tier,
    Points,
    Notice,
    Symbol,
    Disband,
    Restore,
    Dissolve,
    End,
    Compute,
    Show,
    Rename,
    Send,
    List,
    Close,
    History,
}

const SOCIAL: &[(&str, &str, u8, SocialKind)] = &[
    ("clan", "info", 1, SocialKind::Info),
    ("clan", "rename", 2, SocialKind::RenameClan),
    ("clan", "chief", 2, SocialKind::Chief),
    ("clan", "duty", 2, SocialKind::Duty),
    ("clan", "add", 3, SocialKind::Add),
    ("clan", "remove", 2, SocialKind::Remove),
    ("clan", "tier", 2, SocialKind::Tier),
    ("clan", "points", 2, SocialKind::Points),
    ("clan", "notice", 2, SocialKind::Notice),
    ("clan", "symbol", 2, SocialKind::Symbol),
    ("clan", "disband", 3, SocialKind::Disband),
    ("clan", "restore", 3, SocialKind::Restore),
    ("alliance", "dissolve", 2, SocialKind::Dissolve),
    ("clanwar", "end", 2, SocialKind::End),
    ("ranking", "compute", 2, SocialKind::Compute),
    ("ranking", "show", 1, SocialKind::Show),
    ("rename", "", 2, SocialKind::Rename),
    ("mail", "send", 3, SocialKind::Send),
    ("mail", "list", 2, SocialKind::List),
    ("room", "close", 2, SocialKind::Close),
    ("namehistory", "", 2, SocialKind::History),
];

#[derive(Debug, PartialEq)]
pub(super) enum Social<'a> {
    Info(&'a str),
    RenameClan(&'a str, &'a str),
    Chief(&'a str, &'a str),
    Duty(&'a str, u8),
    Add(&'a str, &'a str, Option<u8>),
    Remove(&'a str),
    Tier(&'a str, u8),
    Points(&'a str, Money),
    Notice(&'a str),
    Symbol(&'a str),
    Disband(&'a str),
    Restore(&'a str),
    Dissolve(&'a str),
    End(&'a str, &'a str),
    Compute(u8),
    Show(u8, Option<u8>),
    Rename(&'a str, &'a str),
    Send(&'a str, &'a str, u64, Option<u32>, u32),
    List(&'a str),
    Close(&'a str),
    History { clan: bool, name: &'a str, limit: u16 },
}

pub(super) fn social_help(level: u8) -> impl Iterator<Item = String> {
    SOCIAL
        .iter()
        .filter(move |&&(_, _, minimum, _)| minimum <= level)
        .map(|&(group, sub, _, _)| {
            if sub.is_empty() {
                group.to_owned()
            } else {
                format!("{group} {sub}")
            }
        })
}

fn parse_social<'a>(name: &str, args: &'a str, level: u8) -> Option<Result<Social<'a>, &'static str>> {
    let mut choices = SOCIAL
        .iter()
        .filter(|&&(group, _, _, _)| name.eq_ignore_ascii_case(group))
        .peekable();
    choices.peek()?;
    let (sub, rest) = args
        .trim_start()
        .split_once(char::is_whitespace)
        .unwrap_or((args.trim(), ""));
    Some(
        choices
            .find(|&&(_, word, minimum, _)| {
                minimum <= level && (word.is_empty() || sub.eq_ignore_ascii_case(word))
            })
            .ok_or("unknown command")
            .and_then(|&(_, word, _, kind)| social_args(kind, if word.is_empty() { args } else { rest })),
    )
}

fn words(args: &str) -> Result<Vec<&str>, &'static str> {
    let mut args = args.trim();
    let mut fields = Vec::new();
    while !args.is_empty() && fields.len() < 6 {
        if let Some(quoted) = args.strip_prefix('"') {
            let (field, rest) = quoted.split_once('"').ok_or("unterminated quoted argument")?;
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return Err("invalid command arguments");
            }
            fields.push(field);
            args = rest.trim_start();
        } else {
            let (field, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            fields.push(field);
            args = rest.trim_start();
        }
    }
    if args.is_empty() {
        Ok(fields)
    } else {
        Err("invalid command arguments")
    }
}

fn social_args(kind: SocialKind, args: &str) -> Result<Social<'_>, &'static str> {
    use SocialKind as K;
    if matches!(kind, K::Send) {
        let fields = words(args)?;
        let mut fields = fields.into_iter();
        let target = fields.next().ok_or("missing character")?;
        let subject = fields
            .next()
            .filter(|word| !word.is_empty())
            .ok_or("missing subject")?;
        let money = fields
            .next()
            .map(|word| number(word, "invalid money"))
            .transpose()?
            .unwrap_or(0);
        let item = fields
            .next()
            .map(|word| number(word, "invalid item"))
            .transpose()?;
        let count = fields
            .next()
            .map(|word| number(word, "invalid count"))
            .transpose()?
            .unwrap_or(1);
        if fields.next().is_some() || count == 0 || item == Some(0) {
            return Err("invalid command arguments");
        }
        return Ok(Social::Send(target, subject, money, item, count));
    }
    let args: Vec<_> = args.split_whitespace().take(4).collect();
    let duty = |word| number(word, "invalid duty");
    Ok(match (kind, args.as_slice()) {
        (K::Info, [target]) => Social::Info(target),
        (K::RenameClan, [clan, name]) => Social::RenameClan(clan, name),
        (K::Chief, [clan, character]) => Social::Chief(clan, character),
        (K::Duty, [character, value]) => Social::Duty(character, duty(value)?),
        (K::Add, [clan, character]) => Social::Add(clan, character, None),
        (K::Add, [clan, character, value]) => Social::Add(clan, character, Some(duty(value)?)),
        (K::Remove, [character]) => Social::Remove(character),
        (K::Tier, [clan, tier]) => Social::Tier(clan, number(tier, "invalid tier")?),
        (K::Points, [clan, value]) => Social::Points(clan, money_change(value)?),
        (K::Notice, [clan, clear]) if clear.eq_ignore_ascii_case("clear") => Social::Notice(clan),
        (K::Symbol, [clan, clear]) if clear.eq_ignore_ascii_case("clear") => Social::Symbol(clan),
        (K::Disband, [clan]) => Social::Disband(clan),
        (K::Restore, [clan]) => Social::Restore(clan),
        (K::Dissolve, [clan]) => Social::Dissolve(clan),
        (K::End, [clan, result @ ("win" | "lose" | "draw")]) => Social::End(clan, result),
        (K::Compute, [id]) => Social::Compute(number(id, "invalid ranking")?),
        (K::Show, [id]) => Social::Show(number(id, "invalid ranking")?, None),
        (K::Show, [id, nation]) => Social::Show(
            number(id, "invalid ranking")?,
            Some(number(nation, "invalid nation")?),
        ),
        (K::Rename, [character, name]) => Social::Rename(character, name),
        (K::List, [character]) => Social::List(character),
        (K::Close, [owner]) => Social::Close(owner),
        (K::History, [kind, name, ..]) => {
            let limit = match args.as_slice() {
                [_, _] => 20,
                [_, _, limit] => number(limit, "invalid history limit")?,
                _ => return Err("usage: namehistory <character|clan> <name> [limit]"),
            };
            if !(1..=200).contains(&limit) {
                return Err("history limit must be in 1–200");
            }
            let clan = match *kind {
                "character" => false,
                "clan" => true,
                _ => return Err("history kind must be character or clan"),
            };
            Social::History { clan, name, limit }
        }
        _ => return Err("invalid command arguments"),
    })
}

fn money_change(value: &str) -> Result<Money, &'static str> {
    let amount = |digits: &str| {
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("invalid money amount");
        }
        number(digits, "invalid money amount")
    };
    if let Some(value) = value.strip_prefix('+') {
        Ok(Money::Add(amount(value)?))
    } else if let Some(value) = value.strip_prefix('-') {
        Ok(Money::Subtract(amount(value)?))
    } else {
        Ok(Money::Set(amount(value)?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Money {
    Set(u64),
    Add(u64),
    Subtract(u64),
}

pub(super) fn parse(line: &str, level: u8) -> Result<Command<'_>, &'static str> {
    if line.len() > MAX_LINE_BYTES {
        return Err("command line too long");
    }
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line).trim_start();
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    // ROM-041: `room` also names the chat rooms' `room close` (CSS-133); the event rooms' sub-commands are their own.
    let event_room = name.eq_ignore_ascii_case("room")
        && args.split_whitespace().next().is_some_and(|sub| {
            ["list", "start", "form", "enter", "end"]
                .iter()
                .any(|known| sub.eq_ignore_ascii_case(known))
        });
    if !event_room && let Some(parsed) = parse_social(name, args, level) {
        return parsed.map(Command::Social);
    }
    let (_, _, kind) = COMMANDS
        .iter()
        .find(|&&(command, minimum, _)| minimum <= level && name.eq_ignore_ascii_case(command))
        .ok_or("unknown command")?;
    if matches!(kind, Kind::Notice) {
        return match args.trim() {
            "" => Err("usage: notice <text>"),
            text => Ok(Command::Notice(text)),
        };
    }

    if matches!(kind, Kind::Kick | Kind::Mute | Kind::Ban) {
        return moderation(*kind, args);
    }

    if matches!(kind, Kind::Clock) {
        let fields: Vec<_> = args.split_whitespace().take(6).collect();
        return match fields.as_slice() {
            [] => Ok(Command::Clock(None)),
            [year, month, day, hour, minute] => {
                let parse = |text| number(text, "invalid date component");
                let date = [
                    parse(year)?,
                    parse(month)?,
                    parse(day)?,
                    parse(hour)?,
                    parse(minute)?,
                ];
                if matches!(date, [1..=u16::MAX, 1..=255, 1..=255, 0..=23, 0..=59]) {
                    Ok(Command::Clock(Some(date)))
                } else {
                    Err("invalid world date")
                }
            }
            _ => Err("usage: clock [year month day hour minute]"),
        };
    }
    if matches!(kind, Kind::Room) {
        return room(args, level);
    }
    if matches!(kind, Kind::Castle) {
        return match words(args)?.as_slice() {
            [op, castle, clan] if op.eq_ignore_ascii_case("owner") && !clan.is_empty() => {
                Ok(Command::CastleOwner(number(castle, "invalid castle ID")?, clan))
            }
            _ => Err("usage: castle owner <castle> <clan>"),
        };
    }
    let mut words = args.split_whitespace();
    let first = words.next();
    let second = words.next();
    let third = words.next();
    let fourth = words.next();
    // GM-001: `sealed restore` and `mallpoints <change>` are level-3 commands sharing their word
    // with a lower-level one; below level 3 they are unknown whatever their arguments, so a
    // malformed line does not reveal them.
    let level_three_form = match kind {
        Kind::Sealed => first.is_some_and(|action| action.eq_ignore_ascii_case("restore")),
        Kind::MallPoints => first.is_some_and(integer_token),
        _ => false,
    };
    if level_three_form && level < 3 {
        return Err("unknown command");
    }
    if words.next().is_some() {
        return Err("invalid command arguments");
    }
    match (kind, first, second, third, fourth) {
        (Kind::Help, None, None, None, _) => Ok(Command::Help),
        (Kind::Familiar, name, None, None, None) => Ok(Command::Familiar(name)),
        (Kind::FamiliarLevel, Some(value), name, None, None) => {
            let level = number(value, "invalid familiar level")?;
            if !(1..=1000).contains(&level) {
                return Err("familiar level must be in 1–1000");
            }
            Ok(Command::FamiliarLevel(level, name))
        }
        (Kind::FamiliarFeed, Some(value), name, None, None) => {
            let percent = number::<f64>(value, "invalid familiar satiety")?;
            if !(0.0..=100.0).contains(&percent) {
                return Err("familiar satiety must be in 0–100");
            }
            Ok(Command::FamiliarFeed((percent * 100.0).round() as u16, name))
        }
        (Kind::FamiliarMake, Some(kind), Some(familiar), name, None) => {
            Ok(Command::FamiliarMake(kind, familiar, name))
        }
        (Kind::CompanionDismiss, name, None, None, None) => Ok(Command::CompanionDismiss(name)),
        (Kind::Stalls, None, None, None, _) => Ok(Command::Stalls),
        (Kind::Stall, Some("close"), Some(name), None, _) => Ok(Command::StallClose(name)),
        (Kind::Where, name, None, None, _) => Ok(Command::Where(name)),
        (Kind::Goto, Some(name), None, None, _) => Ok(Command::GotoName(name)),
        (Kind::Goto, Some(zone), Some(x), Some(z), None) => Ok(Command::GotoPoint {
            zone: number(zone, "invalid zone")?,
            x: finite_position(x)?,
            z: finite_position(z)?,
        }),
        (Kind::Summon, Some(name), None, None, _) => Ok(Command::Summon(name)),
        (Kind::Zone, Some(zone), None, None, _) => Ok(Command::Zone(number(zone, "invalid zone")?)),
        (Kind::Spawn, Some(template), count, None, _) => {
            let template = number(template, "invalid NPC template")?;
            let count = count.map_or(Ok(1), |value| number(value, "invalid spawn count"))?;
            if !(1..=100).contains(&count) {
                return Err("spawn count must be in 1–100");
            }
            Ok(Command::Spawn(template, count))
        }
        (Kind::Kill, name, None, None, _) => Ok(Command::Kill(name)),
        (Kind::Heal, name, None, None, _) => Ok(Command::Heal(name)),
        (Kind::Hold, None, None, None, _) => Ok(Command::Hold(true)),
        (Kind::Unhold, None, None, None, _) => Ok(Command::Hold(false)),
        (Kind::Immortal, first, second, None, _) => {
            let state = first.and_then(|word| {
                if word.eq_ignore_ascii_case("on") {
                    Some(true)
                } else if word.eq_ignore_ascii_case("off") {
                    Some(false)
                } else {
                    None
                }
            });
            match (state, first, second) {
                (Some(_), _, name) => Ok(Command::Immortal(state, name)),
                (None, name, None) => Ok(Command::Immortal(None, name)),
                _ => Err("usage: immortal [on|off] [name]"),
            }
        }
        (Kind::Weaken, Some(value), None, None, _) => {
            let percent = number(value, "invalid damage percent")?;
            if percent > 1000 {
                return Err("damage percent must be in 0–1000");
            }
            Ok(Command::Weaken(percent))
        }
        (Kind::Level, Some(level), name, None, _) => {
            Ok(Command::Level(number(level, "invalid level")?, name))
        }
        (Kind::SkillPoints, Some(points), name, None, _) => Ok(Command::SkillPoints(
            number(points, "invalid skill point pool")?,
            name,
        )),
        (Kind::StatPoints, Some(points), name, None, _) => Ok(Command::StatPoints(
            number(points, "invalid stat point pool")?,
            name,
        )),
        (Kind::Experience, Some(change), name, None, _) => {
            // GM-002 (Q-1603): n is 1 to 2,147,483,647, added as it is or subtracted after `-`.
            let change = number::<i32>(change, "invalid experience change")?;
            if change == 0 || change == i32::MIN {
                return Err("experience change must be 1–2147483647 or its negative");
            }
            Ok(Command::Experience(change, name))
        }
        (Kind::SkillReset, name, None, None, _) => Ok(Command::SkillReset(name)),
        (Kind::StatReset, name, None, None, _) => Ok(Command::StatReset(name)),
        (Kind::Status, Some(key), second, third, None) => {
            let (seconds, name) = match (second, third) {
                (Some(value), name)
                    if name.is_some() || value.parse::<f64>().is_ok() || value.starts_with(['+', '-']) =>
                {
                    (number(value, "invalid status duration")?, name)
                }
                (name, None) => (-1.0, name),
                _ => return Err("invalid command arguments"),
            };
            if seconds != -1.0 && !(0.0..=604_800.0).contains(&seconds) {
                return Err("status duration must be -1 or in 0–604800 seconds");
            }
            Ok(Command::Status(key, seconds, name))
        }
        (Kind::Unstatus, key, name, None, _) => Ok(Command::Unstatus(key, name)),
        (Kind::Cooldowns, name, None, None, _) => Ok(Command::Cooldowns(name)),
        (Kind::Cast, Some(skill), name, None, _) => {
            Ok(Command::Cast(number(skill, "invalid skill number")?, name))
        }
        (Kind::Class, Some(class), name, None, _) => {
            Ok(Command::Class(number(class, "invalid class")?, name))
        }
        (Kind::Speed, Some(value), None, None, _) => {
            let factor = number(value, "invalid speed factor")?;
            if !(0.1..=10.0).contains(&factor) {
                return Err("speed factor must be in 0.1–10");
            }
            Ok(Command::Speed(factor))
        }
        (Kind::Equip, Some(slot), Some(item), name, None) => {
            Ok(Command::Equip(slot, number(item, "invalid item number")?, name))
        }
        (kind @ (Kind::Give | Kind::Take), Some(item), second, third, None) => {
            let item = number(item, "invalid item number")?;
            let (count, name) = match (second, third) {
                (Some(value), name) if name.is_some() || integer_token(value) => {
                    (number(value, "invalid item count")?, name)
                }
                (name, None) => (1, name),
                _ => return Err("invalid command arguments"),
            };
            if count == 0 {
                return Err("item count must be positive");
            }
            Ok(match kind {
                Kind::Give => Command::Give(item, count, name),
                _ => Command::Take(item, count, name),
            })
        }
        (Kind::MallPoints, first, second, None, _) => {
            let change = first.filter(|value| integer_token(value));
            if let Some(value) = change {
                if level < 3 {
                    return Err("unknown command");
                }
                Ok(Command::MallPoints(Some(money_change(value)?), second))
            } else if second.is_none() {
                Ok(Command::MallPoints(None, first))
            } else {
                Err("invalid command arguments")
            }
        }
        (Kind::MallGive, Some(offer), name, None, _) => {
            Ok(Command::MallGive(number(offer, "invalid mall offer")?, name))
        }
        (Kind::Money, Some(value), name, None, _) => Ok(Command::Money(money_change(value)?, name)),
        (Kind::Inventory, name, None, None, _) => Ok(Command::Inventory(name)),
        (Kind::Durability, Some(slot), Some(value), name, None) => Ok(Command::Durability(
            slot,
            number(value, "invalid durability")?,
            name,
        )),
        (Kind::State, Some(area), Some(index), Some(state), name) => Ok(Command::State(
            number(area, "invalid area")?,
            number(index, "invalid index")?,
            state,
            name,
        )),
        (Kind::DropTest, Some(table), rolls, None, _) => {
            let rolls = rolls.map_or(Ok(1), |value| number(value, "invalid roll count"))?;
            if rolls == 0 {
                return Err("roll count must be positive");
            }
            Ok(Command::DropTest(number(table, "invalid drop table")?, rolls))
        }
        (Kind::Drop, Some(table), None, None, _) => Ok(Command::Drop(number(table, "invalid drop table")?)),
        (Kind::ItemLog, Some(query), second, third, fourth) => {
            let since = |flag: &str| flag.eq_ignore_ascii_case("--since");
            let (count, from) = match (second, third, fourth) {
                (Some(flag), None, None) if since(flag) => {
                    return Err("usage: itemlog <name|serial> [n] [--since <time>]");
                }
                (count, None, None) => (count, None),
                (Some(flag), Some(time), None) if since(flag) => (None, Some(time)),
                (Some(count), Some(flag), Some(time)) if since(flag) => (Some(count), Some(time)),
                _ => return Err("usage: itemlog <name|serial> [n] [--since <time>]"),
            };
            let count = count.map_or(Ok(20), |value| number(value, "invalid row count"))?;
            if !(1..=200).contains(&count) {
                return Err("row count must be in 1–200");
            }
            Ok(Command::ItemLog(query, count, from))
        }
        (Kind::Showcase, Some(item), name, None, _) => {
            Ok(Command::Showcase(number(item, "invalid item number")?, name))
        }
        (Kind::Fortune, Some(action), name, None, _) if action.eq_ignore_ascii_case("reset") => {
            Ok(Command::FortuneReset(name))
        }
        (Kind::Sealed, Some(action), None, None, _) if action.eq_ignore_ascii_case("list") => {
            Ok(Command::SealedList)
        }
        (Kind::Sealed, Some(action), Some(character), Some(account), Some(slot))
            if action.eq_ignore_ascii_case("restore") =>
        {
            if level < 3 {
                return Err("unknown command");
            }
            let slot = number(slot, "invalid character slot")?;
            if slot > 15 {
                return Err("invalid character slot");
            }
            Ok(Command::SealedRestore(
                number(character, "invalid character id")?,
                account,
                slot,
            ))
        }
        (Kind::Bind, None, None, None, _) => Ok(Command::Bind(None, None)),
        (Kind::Bind, Some(value), name, None, _) if integer_token(value) => {
            Ok(Command::Bind(Some(number(value, "invalid bind id")?), name))
        }
        (Kind::Bind, Some(name), None, None, _) => Ok(Command::Bind(None, Some(name))),
        (Kind::Schedule, Some(id), None, None, _) => {
            Ok(Command::Schedule(number(id, "invalid schedule id")?))
        }
        (Kind::Var, Some(key), value, character, None) => Ok(Command::Var(
            key,
            value
                .map(|value| number(value, "invalid variable value"))
                .transpose()?,
            character,
        )),
        (Kind::WorldVar, Some(key), value, None, _) => Ok(Command::WorldVar(
            key,
            value
                .map(|value| number(value, "invalid variable value"))
                .transpose()?,
        )),
        (Kind::Event, Some(op), Some(war), None, None) if op.eq_ignore_ascii_case("marks") => {
            Ok(Command::EventMarks(number(war, "invalid war ID")?))
        }
        (Kind::Release, Some(name), None, None, None) => Ok(Command::Release(name)),
        (Kind::Event, Some(event), name, None, _) => {
            Ok(Command::Event(number(event, "invalid event id")?, name))
        }
        (Kind::Quests, name, None, None, _) => Ok(Command::Quests(name)),
        (
            Kind::Quest,
            Some(quest),
            Some(status @ ("available" | "active" | "ready" | "done" | "none")),
            third,
            fourth,
        ) => {
            let (step, name) = match (third, fourth) {
                (Some(step), name) if integer_token(step) => {
                    let step = number(step, "invalid quest step")?;
                    if !(1..=32).contains(&step) {
                        return Err("quest step must be in 1–32");
                    }
                    (Some(step), name)
                }
                (name, None) => (None, name),
                _ => return Err("invalid quest arguments"),
            };
            let status = match status {
                "available" => "available",
                "active" => "active",
                "ready" => "ready",
                "done" => "done",
                _ => "none",
            };
            Ok(Command::Quest(
                number(quest, "invalid quest id")?,
                status,
                step,
                name,
            ))
        }
        (Kind::QuestCount, Some(quest), Some(index), Some(value), name) => {
            let index = number(index, "invalid quest counter")?;
            if index > 3 {
                return Err("quest counter must be in 0–3");
            }
            Ok(Command::QuestCount(
                number(quest, "invalid quest id")?,
                index,
                number(value, "invalid counter value")?,
                name,
            ))
        }
        (Kind::Party, name, None, None, _) => Ok(Command::Party(name)),
        (Kind::PartyKick, Some(name), None, None, _) => Ok(Command::PartyKick(name)),
        (Kind::PartyDisband, Some(name), None, None, _) => Ok(Command::PartyDisband(name)),
        (Kind::Time, Some(value), None, None, _) => {
            let hours = number(value, "invalid time in hours")?;
            if !(0.0..24.0).contains(&hours) {
                return Err("time must be in [0, 24) hours");
            }
            Ok(Command::Time(hours))
        }
        (Kind::Weather, Some(preset), intensity, None, _) => {
            let preset = number(preset, "invalid weather preset")?;
            if preset == 0 {
                return Err("weather preset must be in 1–255");
            }
            let intensity = intensity.map_or(Ok(100), |value| number(value, "invalid weather intensity"))?;
            if intensity > 100 {
                return Err("weather intensity must be in 0–100");
            }
            Ok(Command::Weather(preset, intensity))
        }
        (Kind::Unban, Some(name), None, None, _) => Ok(Command::Unban(name)),
        (Kind::Invisible, Some("on"), None, None, _) => Ok(Command::Invisible(true)),
        (Kind::Invisible, Some("off"), None, None, _) => Ok(Command::Invisible(false)),
        (Kind::Shutdown, Some(seconds), None, None, _) => Ok(Command::Shutdown(number(
            seconds,
            "invalid shutdown delay in seconds",
        )?)),
        _ => Err("invalid command arguments"),
    }
}

impl<'a> Command<'a> {
    /// The reason a moderation command's line gives (GM-010), for its audit line (GM-003).
    pub(super) const fn reason(&self) -> Option<&'a str> {
        match *self {
            Self::Kick(_, reason) | Self::Mute(_, _, reason) | Self::Ban(_, _, reason) => reason,
            _ => None,
        }
    }
}

/// GM-010 (Q-1700): `kick <name> [reason]`, `mute <name> <minutes> [reason]` and `ban <name>
/// [duration] [reason]`. The reason is the rest of the line, or one argument in double quotes.
/// A word after the name that starts with a digit is the ban's duration, a whole number with
/// `m`, `h` or `d` (`30m`, `12h`, `7d`); without one the ban lasts until `unban`.
fn moderation(kind: Kind, args: &str) -> Result<Command<'_>, &'static str> {
    let usage = match kind {
        Kind::Kick => "usage: kick <name> [reason]",
        Kind::Mute => "usage: mute <name> <minutes> [reason]",
        _ => "usage: ban <name> [duration] [reason]",
    };
    let (name, rest) = next_word(args).ok_or(usage)?;
    match kind {
        Kind::Kick => Ok(Command::Kick(name, reason(rest)?)),
        Kind::Mute => {
            let (minutes, rest) = next_word(rest).ok_or(usage)?;
            let minutes = number(minutes, "invalid mute duration in minutes")?;
            Ok(Command::Mute(name, minutes, reason(rest)?))
        }
        _ => {
            let (seconds, rest) = match next_word(rest) {
                Some((word, after)) if word.starts_with(|c: char| c.is_ascii_digit()) => {
                    (Some(ban_seconds(word)?), after)
                }
                _ => (None, rest),
            };
            Ok(Command::Ban(name, seconds, reason(rest)?))
        }
    }
}

/// The first word of `args` and what follows it.
fn next_word(args: &str) -> Option<(&str, &str)> {
    let args = args.trim_start();
    if args.is_empty() {
        return None;
    }
    Some(args.split_once(char::is_whitespace).unwrap_or((args, "")))
}

/// A moderation reason: the rest of the line, trimmed, or the text of one double-quoted
/// argument; none when empty.
fn reason(rest: &str) -> Result<Option<&str>, &'static str> {
    let rest = rest.trim();
    let text = match rest.strip_prefix('"') {
        Some(quoted) => {
            let inner = quoted.strip_suffix('"').ok_or("unterminated quoted argument")?;
            if inner.contains('"') {
                return Err("invalid command arguments");
            }
            inner.trim()
        }
        None => rest,
    };
    Ok((!text.is_empty()).then_some(text))
}

/// GM-010: a ban's duration, `<n>m`, `<n>h` or `<n>d` with n at least 1, in seconds.
fn ban_seconds(word: &str) -> Result<u64, &'static str> {
    const INVALID: &str = "invalid ban duration (use 30m, 12h or 7d)";
    let split = word.len().checked_sub(1).ok_or(INVALID)?;
    let (count, unit) = (
        word.get(..split).ok_or(INVALID)?,
        word.get(split..).ok_or(INVALID)?,
    );
    let unit: u64 = match unit {
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return Err(INVALID),
    };
    if !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(INVALID);
    }
    count
        .parse::<u64>()
        .ok()
        .filter(|&count| count > 0)
        .and_then(|count| count.checked_mul(unit))
        .filter(|&seconds| i64::try_from(seconds).is_ok())
        .ok_or(INVALID)
}

pub(super) fn integer_token(value: &str) -> bool {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// ROM-041: `room list` (1), `room enter <zone> <room>` (2), `room end <zone> <room> [nation]` (3); `room start` and
/// `room form` (3) come with the events.
fn room(args: &str, level: u8) -> Result<Command<'_>, &'static str> {
    let fields: Vec<_> = args.split_whitespace().collect();
    let op = fields.first().copied().unwrap_or("");
    let numbers = |zone: &str, room: &str| -> Result<(u16, u16), &'static str> {
        let zone = number(zone, "invalid zone ID")?;
        let room: u16 = number(room, "invalid room number")?;
        (1..=cs_formats::zone_server::MAX_ROOM)
            .contains(&room)
            .then_some((zone, room))
            .ok_or("invalid room number")
    };
    match (
        op.to_ascii_lowercase().as_str(),
        fields.get(1..).unwrap_or_default(),
    ) {
        ("list", []) => Ok(Command::RoomList),
        ("enter", [zone, room]) if level >= 2 => {
            let (zone, room) = numbers(zone, room)?;
            Ok(Command::RoomEnter(zone, room))
        }
        ("end", [zone, room, rest @ ..]) if level >= 3 && rest.len() <= 1 => {
            let (zone, room) = numbers(zone, room)?;
            let nation = rest
                .first()
                .map(|nation| number(nation, "invalid nation"))
                .transpose()?;
            Ok(Command::RoomEnd(zone, room, nation))
        }
        ("start", [event, rest @ ..]) if level >= 3 && rest.len() <= 1 => {
            let event = number(event, "invalid event ID")?;
            let seconds = rest
                .first()
                .map(|seconds| number::<u32>(seconds, "invalid seconds"))
                .transpose()?;
            if seconds.is_some_and(|seconds| !(1..=86_400).contains(&seconds)) {
                return Err("invalid seconds");
            }
            Ok(Command::RoomStart(event, seconds))
        }
        ("form", [event, rest @ ..]) if level >= 3 && rest.len() <= 1 => {
            let event = number(event, "invalid event ID")?;
            match rest.first() {
                None => Ok(Command::RoomForm(event, false)),
                Some(word) if word.eq_ignore_ascii_case("solo") => Ok(Command::RoomForm(event, true)),
                Some(_) => Err("usage: room form <event> [solo]"),
            }
        }
        _ if level >= 3 => Err(
            "usage: room list | room enter <zone> <room> | room end <zone> <room> [nation] | room start <event> \
                 [seconds] | room form <event> [solo]",
        ),
        _ if level >= 2 => Err("usage: room list | room enter <zone> <room>"),
        _ => Err("usage: room list"),
    }
}

fn number<T: std::str::FromStr>(text: &str, error: &'static str) -> Result<T, &'static str> {
    text.parse().map_err(|_| error)
}

fn finite_position(text: &str) -> Result<f32, &'static str> {
    let value: f32 = number(text, "invalid position")?;
    value.is_finite().then_some(value).ok_or("invalid position")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_css_18_social_command_bounds() {
        assert!(matches!(
            parse(r#"/MAIL send Nora "Welcome back" 7 19 1"#, 3),
            Ok(Command::Social(Social::Send(
                "Nora",
                "Welcome back",
                7,
                Some(19),
                1
            )))
        ));
        for line in [
            r#"mail send Nora "missing close"#,
            r#"mail send Nora "bad"tail"#,
            "mail send Nora subject 18446744073709551616",
            "mail send Nora subject 0 4 0",
            "clan add Stone Nora 256",
            "clanwar end Stone",
            "clan notice Stone",
            "namehistory character",
            "namehistory unknown Nova",
            "namehistory character Nova 0",
            "namehistory clan Azure 201",
            "ranking show 256",
            "rename",
            "rename Nora",
        ] {
            assert!(parse(line, 3).is_err(), "{line}");
        }
        assert_eq!(
            parse(&format!("mail send Nora {}", "x".repeat(MAX_LINE_BYTES)), 3),
            Err("command line too long")
        );
        assert_eq!(parse("mail send Nora \"unterminated", 2), Err("unknown command"));
        assert_eq!(
            parse("namehistory character Nova 200", 2),
            Ok(Command::Social(Social::History {
                clan: false,
                name: "Nova",
                limit: 200
            }))
        );
        assert_eq!(parse("namehistory clan Azure", 1), Err("unknown command"));
    }

    #[test]
    fn truncated_oversized_and_non_finite_commands_are_rejected() {
        assert_eq!(parse("goto 1 2", 2), Err("invalid command arguments"));
        assert_eq!(parse("goto 1 NaN 2", 2), Err("invalid position"));
        assert!(parse(&"x".repeat(MAX_LINE_BYTES + 1), 3).is_err());
        assert_eq!(parse("shutdown nonsense", 2), Err("unknown command"));
    }

    /// GM-002, T-GM-01 (Q-1779): `hold` and `unhold` take no argument and `immortal` takes an
    /// optional `on`/`off` and an optional name; all three are level 2 and unknown below it.
    #[test]
    fn rom_041_room_list_enter_and_end_parse_at_their_levels() {
        assert_eq!(parse("room list", 1), Ok(Command::RoomList));
        assert_eq!(parse("room enter 21 3", 2), Ok(Command::RoomEnter(21, 3)));
        assert_eq!(parse("room end 21 3", 3), Ok(Command::RoomEnd(21, 3, None)));
        assert_eq!(parse("room END 21 3 2", 3), Ok(Command::RoomEnd(21, 3, Some(2))));
        assert_eq!(parse("room list", 0), Err("unknown command"));
        assert!(parse("room enter 21 3", 1).is_err());
        assert!(parse("room end 21 3", 2).is_err());
        for line in [
            "room",
            "room enter 21",
            "room enter 21 0",
            "room enter 21 251",
            "room end 21 3 2 1",
            "room start",
            "room start 4 0",
            "room start 4 10 11",
            "room form 4 duo",
        ] {
            assert!(parse(line, 3).is_err(), "{line}");
        }
        assert_eq!(parse("room start 4", 3), Ok(Command::RoomStart(4, None)));
        assert_eq!(parse("room start 4 30", 3), Ok(Command::RoomStart(4, Some(30))));
        assert_eq!(parse("room form 4", 3), Ok(Command::RoomForm(4, false)));
        assert_eq!(parse("room form 4 SOLO", 3), Ok(Command::RoomForm(4, true)));
        assert!(parse("room start 4", 2).is_err());
        assert!(parse("room form 4", 2).is_err());
        // The chat rooms' `room close` keeps its meaning.
        assert!(matches!(parse("room close Amity", 2), Ok(Command::Social(_))));
    }

    #[test]
    fn gm_002_q_1779_hold_unhold_and_immortal_parse_at_level_two() {
        assert_eq!(parse("hold", 2), Ok(Command::Hold(true)));
        assert_eq!(parse("/UNHOLD", 3), Ok(Command::Hold(false)));
        assert_eq!(parse("immortal", 2), Ok(Command::Immortal(None, None)));
        assert_eq!(parse("immortal on", 2), Ok(Command::Immortal(Some(true), None)));
        assert_eq!(
            parse("immortal OFF Amity", 2),
            Ok(Command::Immortal(Some(false), Some("Amity")))
        );
        assert_eq!(
            parse("immortal Amity", 2),
            Ok(Command::Immortal(None, Some("Amity")))
        );
        for line in ["hold", "unhold", "immortal", "immortal on"] {
            assert_eq!(parse(line, 1), Err("unknown command"), "{line}");
            assert_eq!(parse(line, 0), Err("unknown command"), "{line}");
        }
        for line in [
            "hold Amity",
            "unhold 3",
            "immortal maybe Amity",
            "immortal on Amity extra",
        ] {
            assert!(parse(line, 2).is_err(), "{line}");
        }
    }

    /// GM-002 (Q-1791): `weaken <percent>` takes one integer in 0–1000 and no name; it is level 2
    /// and unknown below it. A missing, out-of-range or non-integer value is refused.
    #[test]
    fn gm_002_q_1791_weaken_takes_a_percent_in_0_to_1000_at_level_two() {
        assert_eq!(parse("weaken 10", 2), Ok(Command::Weaken(10)));
        assert_eq!(parse("/WEAKEN 0", 3), Ok(Command::Weaken(0)));
        assert_eq!(parse("weaken 100", 2), Ok(Command::Weaken(100)));
        assert_eq!(parse("weaken 1000", 2), Ok(Command::Weaken(1000)));
        for line in ["weaken 10", "weaken"] {
            assert_eq!(parse(line, 1), Err("unknown command"), "{line}");
            assert_eq!(parse(line, 0), Err("unknown command"), "{line}");
        }
        assert_eq!(parse("weaken 1001", 2), Err("damage percent must be in 0–1000"));
        assert_eq!(parse("weaken 70000", 2), Err("invalid damage percent"));
        for line in ["weaken -1", "weaken 2.5", "weaken half", "weaken 1e2"] {
            assert_eq!(parse(line, 2), Err("invalid damage percent"), "{line}");
        }
        for line in ["weaken", "weaken 10 Amity", "weaken 10 20 30"] {
            assert_eq!(parse(line, 2), Err("invalid command arguments"), "{line}");
        }
    }

    /// GM-002 (Q-1578): `statpoints <n> [name]` at level 2 sets the free stat-point pool, a u16
    /// as the pool `level_rewards` fills is; anything else is refused.
    #[test]
    fn gm_002_q_1578_statpoints_takes_a_pool_and_an_optional_name_at_level_two() {
        assert_eq!(parse("statpoints 0", 2), Ok(Command::StatPoints(0, None)));
        assert_eq!(
            parse("/statpoints 65535", 3),
            Ok(Command::StatPoints(65_535, None))
        );
        assert_eq!(
            parse("statpoints 7 Amity", 2),
            Ok(Command::StatPoints(7, Some("Amity")))
        );
        for (line, error) in [
            ("statpoints", "invalid command arguments"),
            ("statpoints x", "invalid stat point pool"),
            ("statpoints -1", "invalid stat point pool"),
            ("statpoints 65536", "invalid stat point pool"),
            ("statpoints 1.5", "invalid stat point pool"),
            ("statpoints 1 Amity extra", "invalid command arguments"),
        ] {
            assert_eq!(parse(line, 2), Err(error), "{line}");
        }
        for level in [0, 1] {
            assert_eq!(parse("statpoints 7", level), Err("unknown command"));
        }
    }

    /// GM-002 (Q-1603): `exp <n> [name]` and `exp -<n> [name]` at level 2 take n from 1 to
    /// 2,147,483,647; `statreset [name]` takes only the optional name. Both are unknown below 2.
    #[test]
    fn gm_002_q_1603_exp_and_statreset_arguments_at_level_two() {
        assert_eq!(parse("exp 1", 2), Ok(Command::Experience(1, None)));
        assert_eq!(
            parse("/EXP 2147483647 Amity", 3),
            Ok(Command::Experience(i32::MAX, Some("Amity")))
        );
        assert_eq!(
            parse("exp -2147483647", 2),
            Ok(Command::Experience(-i32::MAX, None))
        );
        assert_eq!(
            parse("exp -5 Amity", 2),
            Ok(Command::Experience(-5, Some("Amity")))
        );
        let range = "experience change must be 1–2147483647 or its negative";
        for (line, error) in [
            ("exp", "invalid command arguments"),
            ("exp 0", range),
            ("exp -0", range),
            ("exp -2147483648", range),
            ("exp 2147483648", "invalid experience change"),
            ("exp 1.5", "invalid experience change"),
            ("exp x", "invalid experience change"),
            ("exp 1 Amity extra", "invalid command arguments"),
        ] {
            assert_eq!(parse(line, 2), Err(error), "{line}");
        }
        assert_eq!(parse("statreset", 2), Ok(Command::StatReset(None)));
        assert_eq!(
            parse("/statreset Amity", 3),
            Ok(Command::StatReset(Some("Amity")))
        );
        assert_eq!(
            parse("statreset Amity extra", 2),
            Err("invalid command arguments")
        );
        for level in [0, 1] {
            assert_eq!(parse("exp 1", level), Err("unknown command"));
            assert_eq!(parse("statreset", level), Err("unknown command"));
        }
    }

    #[test]
    fn m6_arguments_and_spawn_count_bounds() {
        assert_eq!(parse("/spawn 7", 2), Ok(Command::Spawn(7, 1)));
        assert_eq!(parse("spawn 7 100", 2), Ok(Command::Spawn(7, 100)));
        assert_eq!(parse("kill", 2), Ok(Command::Kill(None)));
        assert_eq!(parse("kill Amity", 2), Ok(Command::Kill(Some("Amity"))));
        assert_eq!(parse("heal", 2), Ok(Command::Heal(None)));
        assert_eq!(parse("heal Amity", 2), Ok(Command::Heal(Some("Amity"))));
        assert_eq!(parse("level 2", 2), Ok(Command::Level(2, None)));
        assert_eq!(parse("level 2 Amity", 2), Ok(Command::Level(2, Some("Amity"))));
        for line in [
            "spawn",
            "spawn 7 0",
            "spawn 7 101",
            "kill A B",
            "heal A B",
            "level",
            "level 65536",
        ] {
            assert!(parse(line, 2).is_err(), "{line}");
            assert_eq!(parse(line, 1), Err("unknown command"));
        }
    }

    #[test]
    fn sks_100_skill_command_arguments_and_levels() {
        assert_eq!(
            parse("/status rooted 1.25 Amity", 2),
            Ok(Command::Status("rooted", 1.25, Some("Amity")))
        );
        assert_eq!(
            parse("status rooted Amity", 2),
            Ok(Command::Status("rooted", -1.0, Some("Amity")))
        );
        assert_eq!(
            parse("status rooted", 2),
            Ok(Command::Status("rooted", -1.0, None))
        );
        assert_eq!(
            parse("unstatus * Amity", 2),
            Ok(Command::Unstatus(Some("*"), Some("Amity")))
        );
        assert_eq!(parse("unstatus", 2), Ok(Command::Unstatus(None, None)));
        assert_eq!(parse("cooldowns Amity", 2), Ok(Command::Cooldowns(Some("Amity"))));
        assert_eq!(
            parse("cast 70000 Amity", 3),
            Ok(Command::Cast(70000, Some("Amity")))
        );
        assert_eq!(parse("cast 70000", 2), Err("unknown command"));
        for line in [
            "status",
            "status rooted -0.25",
            "status rooted 604801",
            "status rooted inf",
            "status rooted NaN",
            "status rooted bad Amity",
            "status rooted 1 Amity extra",
            "unstatus rooted Amity extra",
            "cooldowns Amity extra",
            "cast",
            "cast 4294967296",
            "cast 7 A B",
        ] {
            assert!(parse(line, 3).is_err(), "{line}");
            assert_eq!(parse(line, 1), Err("unknown command"));
        }
    }

    /// GM-001, T-GM-01: a level-3 form of a lower-level word is unknown below level 3, also
    /// when its arguments do not parse.
    #[test]
    fn gm_010_q_1700_ban_unban_and_moderation_reasons_follow_their_grammar() {
        // `ban` and `unban` are level 3; below it they are unknown whatever the arguments.
        for line in ["ban Rowdy", "ban Rowdy 7d spam", "unban Rowdy", "ban"] {
            for level in 0..3 {
                assert_eq!(parse(line, level), Err("unknown command"), "{line} at {level}");
            }
        }
        // The duration is a whole number of minutes, hours or days; none bans until `unban`.
        for (line, seconds) in [
            ("ban Rowdy", None),
            ("ban Rowdy 30m", Some(1_800)),
            ("ban Rowdy 12h", Some(43_200)),
            ("BAN Rowdy 7d", Some(604_800)),
        ] {
            assert_eq!(parse(line, 3), Ok(Command::Ban("Rowdy", seconds, None)), "{line}");
        }
        let invalid = Err("invalid ban duration (use 30m, 12h or 7d)");
        for line in [
            "ban Rowdy 0m",
            "ban Rowdy 7",
            "ban Rowdy 7w",
            "ban Rowdy 1.5h",
            "ban Rowdy 7dd",
            "ban Rowdy 99999999999999999999d",
            "ban Rowdy 999999999999999d",
        ] {
            assert_eq!(parse(line, 3), invalid, "{line}");
        }
        assert_eq!(parse("ban", 3), Err("usage: ban <name> [duration] [reason]"));
        // The reason is the rest of the line, or one argument in double quotes.
        assert_eq!(
            parse("ban Rowdy 2h market spam  ", 3),
            Ok(Command::Ban("Rowdy", Some(7_200), Some("market spam")))
        );
        assert_eq!(
            parse("ban Rowdy \"7d of spam\"", 3),
            Ok(Command::Ban("Rowdy", None, Some("7d of spam")))
        );
        assert_eq!(
            parse("ban Rowdy spam for 7d", 3),
            Ok(Command::Ban("Rowdy", None, Some("spam for 7d")))
        );
        assert_eq!(
            parse("ban Rowdy 2h \"\"", 3),
            Ok(Command::Ban("Rowdy", Some(7_200), None))
        );
        assert_eq!(parse("ban Rowdy \"spam", 3), Err("unterminated quoted argument"));
        assert_eq!(
            parse("ban Rowdy \"a\" \"b\"", 3),
            Err("invalid command arguments")
        );
        assert_eq!(parse("unban Rowdy", 3), Ok(Command::Unban("Rowdy")));
        assert_eq!(parse("unban Rowdy now", 3), Err("invalid command arguments"));
        // `kick` and `mute` take an optional reason after their arguments.
        assert_eq!(parse("kick Rowdy", 2), Ok(Command::Kick("Rowdy", None)));
        assert_eq!(
            parse("kick Rowdy \"being rude\"", 2),
            Ok(Command::Kick("Rowdy", Some("being rude")))
        );
        assert_eq!(parse("mute Rowdy 5", 2), Ok(Command::Mute("Rowdy", 5, None)));
        assert_eq!(
            parse("mute Rowdy 5 flooding the market", 2),
            Ok(Command::Mute("Rowdy", 5, Some("flooding the market")))
        );
        assert_eq!(
            parse("mute Rowdy", 2),
            Err("usage: mute <name> <minutes> [reason]")
        );
        assert_eq!(parse("mute Rowdy x", 2), Err("invalid mute duration in minutes"));
        assert_eq!(parse("kick", 2), Err("usage: kick <name> [reason]"));
        // The reason is what the audit line records.
        for (line, level, reason) in [
            ("ban Rowdy 1d cheating", 3, Some("cheating")),
            ("kick Rowdy afk", 2, Some("afk")),
            ("mute Rowdy 1 \"spam\"", 2, Some("spam")),
            ("mute Rowdy 1", 2, None),
            ("unban Rowdy", 3, None),
            ("where Rowdy", 1, None),
        ] {
            assert_eq!(parse(line, level).unwrap().reason(), reason, "{line}");
        }
    }

    #[test]
    fn gm_001_level_three_forms_are_unknown_below_level_three_whatever_the_arguments() {
        for line in [
            "sealed restore 1 Account 0",
            "sealed restore x",
            "sealed restore",
            "SEALED Restore 1 2 3 4 5",
            "mallpoints +1 Amity",
            "mallpoints 5 Amity extra words here",
        ] {
            for level in 0..3 {
                assert_eq!(parse(line, level), Err("unknown command"), "{line} at {level}");
            }
            assert_ne!(parse(line, 3), Err("unknown command"), "{line}");
        }
        assert_eq!(parse("sealed list", 2), Ok(Command::SealedList));
        assert_eq!(
            parse("mallpoints Amity", 1),
            Ok(Command::MallPoints(None, Some("Amity")))
        );
        assert_eq!(parse("sealed bogus", 2), Err("invalid command arguments"));
    }

    #[test]
    fn m8_optional_arguments_and_bounds() {
        assert_eq!(parse("give 17", 2), Ok(Command::Give(17, 1, None)));
        assert_eq!(parse("take 17 Amity", 2), Ok(Command::Take(17, 1, Some("Amity"))));
        assert_eq!(
            parse("give 17 4 Amity", 2),
            Ok(Command::Give(17, 4, Some("Amity")))
        );
        assert_eq!(
            parse("money -12", 2),
            Ok(Command::Money(Money::Subtract(12), None))
        );
        assert_eq!(parse("itemlog Amity", 2), Ok(Command::ItemLog("Amity", 20, None)));
        assert_eq!(
            parse("itemlog 123 200", 2),
            Ok(Command::ItemLog("123", 200, None))
        );
        // GM-010: from a time.
        assert_eq!(
            parse("itemlog Amity --since 2h", 2),
            Ok(Command::ItemLog("Amity", 20, Some("2h")))
        );
        assert_eq!(
            parse("itemlog Amity 5 --SINCE 2026-12-01T00:00:00Z", 2),
            Ok(Command::ItemLog("Amity", 5, Some("2026-12-01T00:00:00Z")))
        );
        for line in [
            "itemlog Amity --since",
            "itemlog Amity 5 --until 2h",
            "itemlog Amity 5 6",
        ] {
            assert_eq!(
                parse(line, 2),
                Err("usage: itemlog <name|serial> [n] [--since <time>]"),
                "{line}"
            );
        }
        assert_eq!(
            parse("state 1 0 locked Amity", 2),
            Ok(Command::State(1, 0, "locked", Some("Amity")))
        );
        for line in [
            "equip 0",
            "give 17 0",
            "give 17 4294967296",
            "take 17 -1",
            "money --12",
            "money 18446744073709551616",
            "inventory A B",
            "durability 0",
            "state 1 0",
            "state 1 0 normal A B",
            "droptest 1 0",
            "droptest 1 4294967296",
            "drop 1 2",
            "itemlog A 0",
            "itemlog A 201",
        ] {
            assert!(parse(line, 3).is_err(), "{line}");
        }
        assert!(parse(&format!("give 17 {}", "a".repeat(MAX_LINE_BYTES)), 3).is_err());
    }
}
