//! WAR-011/WAR-113 schedules. All deadlines are UTC, including overnight windows.

const DAY: i64 = 86_400;
const MINUTE: i64 = 60;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleTable {
    #[serde(default)]
    entries: Vec<ScheduleEntry>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleEntry {
    war: u16,
    weekdays: Vec<u8>,
    start: String,
    end: String,
    #[serde(default)]
    warn: Vec<u16>,
}

pub(super) fn from_table(table: &toml::Table) -> Result<Vec<Schedule>, String> {
    // Q: The server config registry takes a table at war.schedule. Its entries
    // array keeps schedule priority explicit when scheduled wars overlap.
    let table: ScheduleTable = toml::Value::Table(table.clone())
        .try_into()
        .map_err(|error| format!("invalid [war] schedule: {error}"))?;
    if table.entries.len() > 64 {
        return Err("invalid [war] schedule: expected at most 64 entries".into());
    }
    table
        .entries
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            Schedule::new(row.war, row.weekdays, &row.start, &row.end, row.warn)
                .map_err(|error| format!("invalid [war] schedule entry {}: {error}", index + 1))
        })
        .collect()
}

/// One realm-time war schedule. Weekdays use 0 for Sunday.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    war: u16,
    weekdays: Vec<u8>,
    start: u16,
    end: u16,
    warn: Vec<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    pub war: u16,
    pub start: i64,
    pub end: i64,
}

impl Schedule {
    /// Returns an error when a schedule field is outside the WAR-113 bounds.
    pub fn new(
        war: u16,
        weekdays: Vec<u8>,
        start: &str,
        end: &str,
        warn: Vec<u16>,
    ) -> Result<Self, &'static str> {
        if war == 0
            || weekdays.is_empty()
            || weekdays.len() > 7
            || weekdays.iter().any(|day| *day > 6)
            || warn.len() > 4
        {
            return Err("invalid war, weekdays or warning list");
        }
        Ok(Self {
            war,
            weekdays,
            start: time(start).ok_or("invalid schedule start, expected HH:MM")?,
            end: time(end).ok_or("invalid schedule end, expected HH:MM")?,
            warn,
        })
    }

    pub(super) fn war(&self) -> u16 {
        self.war
    }

    fn window(&self, date: i64, offset: i64) -> Option<Window> {
        // 1970-01-01 was Thursday.
        let weekday = (date + 4).rem_euclid(7) as u8;
        if !self.weekdays.contains(&weekday) {
            return None;
        }
        let midnight = date * DAY - offset;
        let start = midnight + i64::from(self.start) * MINUTE;
        let end = midnight + i64::from(self.end) * MINUTE + if self.end <= self.start { DAY } else { 0 };
        Some(Window {
            war: self.war,
            start,
            end,
        })
    }

    pub(super) fn active(&self, utc: i64, offset_minutes: i16) -> Option<Window> {
        let offset = i64::from(offset_minutes) * MINUTE;
        let date = (utc + offset).div_euclid(DAY);
        [date, date - 1].into_iter().find_map(|date| {
            self.window(date, offset)
                .filter(|window| (window.start..window.end).contains(&utc))
        })
    }

    pub(super) fn warnings(&self, minute: i64, offset_minutes: i16) -> impl Iterator<Item = u16> + '_ {
        let offset = i64::from(offset_minutes) * MINUTE;
        self.warn.iter().copied().filter(move |&warning| {
            let starts = (minute + i64::from(warning)) * MINUTE;
            self.window((starts + offset).div_euclid(DAY), offset)
                .is_some_and(|window| window.start == starts)
        })
    }

    pub(super) fn start_label(&self) -> String {
        format!("{:02}:{:02}", self.start / 60, self.start % 60)
    }
}

pub(super) fn time(text: &str) -> Option<u16> {
    let [h1, h2, b':', m1, m2] = *text.as_bytes() else {
        return None;
    };
    if ![h1, h2, m1, m2].into_iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pair = |a: u8, b: u8| u16::from(a - b'0') * 10 + u16::from(b - b'0');
    let (hour, minute) = (pair(h1, h2), pair(m1, m2));
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_war_03_realm_schedule_at_utc_plus_540_and_overnight() {
        let s = Schedule::new(1, vec![4], "09:01", "09:03", vec![1]).unwrap();
        assert_eq!(s.active(59, 540), None);
        let window = Window {
            war: 1,
            start: 60,
            end: 180,
        };
        assert_eq!(s.active(60, 540), Some(window));
        assert_eq!(s.active(179, 540), Some(window));
        assert_eq!(s.active(180, 540), None);
        assert_eq!(s.warnings(0, 540).collect::<Vec<_>>(), [1]);

        let s = Schedule::new(1, vec![4], "23:00", "01:00", vec![]).unwrap();
        assert_eq!(
            s.active(15 * 3600, 540),
            Some(Window {
                war: 1,
                start: 14 * 3600,
                end: 16 * 3600
            })
        );
        assert_eq!(s.active(16 * 3600, 540), None);
        assert!(Schedule::new(1, vec![7], "23:00", "01:00", vec![]).is_err());
        assert!(Schedule::new(1, vec![4], "24:00", "01:00", vec![]).is_err());
    }
}
