//! UTC, uptime and game-calendar schedules (NQS-113).

use std::collections::BTreeMap;
use std::sync::Mutex;

use cs_formats::table::{KeyRef, RowRef, Table, Value};
use cs_proto::{Notice, ServerMessage};
use cs_world::environment::Date;
use tokio::time::Instant;

use crate::net::HostedWorld;

const DAY: i64 = cs_storage::SECS_PER_DAY;

#[derive(Clone, Copy, Debug)]
enum When {
    Every(i64),
    Daily(i64),
    Weekly { at: i64, weekday: i64 },
    GameHour,
    GameDay(u8),
}

impl When {
    fn slot(self, time: Time) -> Option<i128> {
        let (date, hour) = time.game;
        let day = (i128::from(date.year) << 32) | (i128::from(date.month) << 16) | i128::from(date.day);
        let slot = match self {
            Self::Every(seconds) => i128::from(time.uptime / seconds),
            Self::Daily(at) => (i128::from(time.utc) - i128::from(at)).div_euclid(i128::from(DAY)),
            Self::Weekly { at, weekday } => {
                // 1970-01-01 was Thursday. The spec's weekday origin is Sunday.
                (i128::from(time.utc) - i128::from(at) + i128::from((4 - weekday) * DAY))
                    .div_euclid(i128::from(7 * DAY))
            }
            Self::GameHour => day * 24 + i128::from(hour),
            Self::GameDay(at) if hour >= at => day,
            Self::GameDay(_) => return None,
        };
        Some(slot)
    }
}

#[derive(Clone, Copy)]
struct Time {
    uptime: i64,
    utc: i64,
    game: (Date, u8),
}

#[derive(Clone, Debug)]
enum Action {
    Notice(Notice),
    Event(u32),
    NoAudience,
}

#[derive(Clone, Debug)]
struct Schedule {
    when: When,
    from: i64,
    until: i64,
    action: Action,
}

impl Schedule {
    fn load(row: RowRef<'_>) -> Option<(u16, Self)> {
        let KeyRef::U32(id) = row.key() else { return None };
        let uint = |name| match row.get(name) {
            Some(Value::UInt(value)) => i64::try_from(value).ok(),
            _ => None,
        };
        let int = |name| match row.get(name) {
            Some(Value::Int(value)) => Some(value),
            _ => None,
        };
        let label = |name| match row.get(name) {
            Some(Value::Enum { name, .. } | Value::Str(name) | Value::Text(name)) => Some(name),
            _ => None,
        };
        let when = match label("when")? {
            "every" => When::Every(uint("every")?.max(10)),
            "daily" => When::Daily(uint("at")?),
            "weekly" => When::Weekly {
                at: uint("at")?,
                weekday: uint("weekday")?,
            },
            "game_hour" => When::GameHour,
            "game_day" => When::GameDay(u8::try_from(uint("at")?).ok()?),
            _ => return None,
        };
        let action = match label("action")? {
            "event" => Action::Event(u32::try_from(uint("event")?).ok()?),
            "notice" if label("to") == Some("world") => Action::Notice(Notice {
                kind: label("kind")?.into(),
                text: Some(label("text")?.into()),
                literal: None,
                from: None,
                // Content authors supply STR-012 markers in schedule arguments.
                args: match row.get("args") {
                    Some(Value::List(args)) => args
                        .into_iter()
                        .filter_map(|arg| match arg {
                            Value::Str(text) => Some(text.into()),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                },
            }),
            "notice" => Action::NoAudience,
            _ => return None,
        };
        Some((
            u16::try_from(id).ok()?,
            Self {
                when,
                from: int("from").unwrap_or(i64::MIN),
                until: int("until").unwrap_or(i64::MAX),
                action,
            },
        ))
    }
}

pub(crate) struct Schedules {
    rows: BTreeMap<u16, Schedule>,
    seen: Mutex<BTreeMap<u16, i128>>,
    started: Instant,
}

impl Schedules {
    pub(crate) fn new(table: Option<&Table>, clock: &crate::clock::WorldClock) -> Self {
        let rows: BTreeMap<_, _> = table
            .into_iter()
            .flat_map(Table::rows)
            .filter_map(Schedule::load)
            .collect();
        let started = Instant::now();
        let (date, hour, _) = clock.game_stamp();
        let time = Time {
            uptime: 0,
            utc: crate::login::now(),
            game: (date, hour),
        };
        Self::start(rows, started, time)
    }

    fn start(rows: BTreeMap<u16, Schedule>, started: Instant, time: Time) -> Self {
        let seen = rows
            .iter()
            .filter_map(|(&id, row)| Some((id, row.when.slot(time)?)))
            .collect();
        Self {
            rows,
            seen: Mutex::new(seen),
            started,
        }
    }

    pub(crate) async fn tick(&self, world: &HostedWorld) {
        let (date, hour, _) = world.clock.game_stamp();
        let time = Time {
            uptime: self.started.elapsed().as_secs() as i64,
            utc: crate::login::now(),
            game: (date, hour),
        };
        for action in self.take_due(time) {
            if let Err(error) = action.run(world).await {
                tracing::warn!(world = world.config.id, %error, "scheduled action failed");
            }
        }
    }

    fn take_due(&self, time: Time) -> Vec<&Action> {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rows
            .iter()
            .filter_map(|(&id, row)| {
                let slot = row.when.slot(time)?;
                let last = seen.entry(id).or_insert(i128::MIN);
                if slot <= *last {
                    return None;
                }
                *last = slot;
                (row.from..=row.until).contains(&time.utc).then_some(&row.action)
            })
            .collect()
    }

    pub(crate) async fn run_now(&self, world: &HostedWorld, id: u16) -> Result<&'static str, &'static str> {
        let schedule = self.rows.get(&id).ok_or("unknown schedule")?;
        schedule.action.run(world).await
    }
}

impl Action {
    async fn run(&self, world: &HostedWorld) -> Result<&'static str, &'static str> {
        match self {
            Self::Notice(notice) => {
                for zone in world.zones.values() {
                    if let Err(error) = zone.broadcast(ServerMessage::Notice(notice.clone())).await {
                        tracing::warn!(%error, "could not broadcast scheduled notice");
                    }
                }
                Ok("notice sent")
            }
            Self::Event(event) => super::run_event_set(world, None, *event).await,
            Self::NoAudience => Ok("no recipients in world context"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_nqs_14_schedule_slots_follow_each_of_the_five_clocks() {
        let time = |utc, uptime, day, hour| Time {
            utc,
            uptime,
            game: (
                Date {
                    year: 1,
                    month: 1,
                    day,
                },
                hour,
            ),
        };
        let before = time(9, 9, 1, 3);
        let due = time(10, 10, 1, 4);
        let same_slot = time(11, 11, 1, 4);
        for when in [
            When::Every(10),
            When::Daily(10),
            When::Weekly { at: 10, weekday: 4 },
            When::GameHour,
            When::GameDay(4),
        ] {
            let make = |time| {
                Schedules::start(
                    BTreeMap::from([(
                        1,
                        Schedule {
                            when,
                            from: 10,
                            until: 11,
                            action: Action::NoAudience,
                        },
                    )]),
                    Instant::now(),
                    time,
                )
            };
            let running = make(before);
            assert!(running.take_due(before).is_empty(), "{when:?}");
            assert_eq!(running.take_due(due).len(), 1, "{when:?}");
            assert!(running.take_due(due).is_empty(), "{when:?}");
            assert!(running.take_due(same_slot).is_empty(), "{when:?}");
            assert!(make(due).take_due(same_slot).is_empty(), "{when:?}");
        }
        assert!(When::GameDay(4).slot(time(20, 20, 2, 4)) > When::GameDay(4).slot(due));
    }
}
