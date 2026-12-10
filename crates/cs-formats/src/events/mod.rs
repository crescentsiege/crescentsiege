//! NQS-020–022 event-set declarations. These assets describe operations for a separate consumer.

use std::{collections::BTreeSet, fmt, marker::PhantomData};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, IgnoredAny, SeqAccess, Visitor},
};
use toml::Table;

mod operations;
mod references;

pub use references::Reference;

pub const SUFFIX: &str = ".csevt";
pub const GLOBAL_ID: &str = "events/global.csevt";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_EVENTS: usize = 65_536;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("event set exceeds {MAX_BYTES} bytes")]
    Size,
    #[error("invalid event TOML: {0}")]
    Read(#[from] toml::de::Error),
    #[error("cannot write event TOML: {0}")]
    Write(#[from] toml::ser::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventSet {
    pub format: u32,
    #[serde(rename = "event", deserialize_with = "bounded::<_, _, MAX_EVENTS>")]
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: u32,
    #[serde(
        default,
        rename = "when",
        deserialize_with = "bounded::<_, _, 32>",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub conditions: Vec<Table>,
    #[serde(
        default,
        rename = "do",
        deserialize_with = "bounded::<_, _, 64>",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub actions: Vec<Table>,
    #[serde(rename = "else", skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<u32>,
}

fn bounded<'de, D, T, const N: usize>(de: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Bounded<T, const N: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Bounded<T, N> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "at most {N} entries")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
            let mut entries = Vec::new();
            while entries.len() < N {
                let Some(entry) = seq.next_element()? else {
                    return Ok(entries);
                };
                entries.push(entry);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_length(N + 1, &self));
            }
            Ok(entries)
        }
    }

    de.deserialize_seq(Bounded::<T, N>(PhantomData))
}

impl EventSet {
    pub fn from_slice(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::Size);
        }
        let set: Self = toml::from_slice(bytes)?;
        set.check()?;
        Ok(set)
    }

    pub fn to_toml(&self) -> Result<String, Error> {
        self.check()?;
        let text = toml::to_string(self)?;
        if text.len() > MAX_BYTES {
            return Err(Error::Size);
        }
        Ok(text)
    }

    pub fn check(&self) -> Result<(), Error> {
        if self.format != FORMAT_VERSION || self.events.len() > MAX_EVENTS {
            return Err(Error::Invalid(format!(
                "expected format 1 and at most {MAX_EVENTS} events"
            )));
        }

        let mut ids = BTreeSet::new();
        for event in &self.events {
            if !ids.insert(event.id) {
                return Err(Error::Invalid(format!("duplicate event {}", event.id)));
            }
            if event.conditions.len() > 32 || event.actions.len() > 64 {
                return Err(Error::Invalid(format!(
                    "event {}: too many conditions or actions",
                    event.id
                )));
            }
            for (name, list, action) in [("when", &event.conditions, false), ("do", &event.actions, true)] {
                for (index, operation) in list.iter().enumerate() {
                    operations::check(operation, action, 0).map_err(|error| {
                        Error::Invalid(format!("event {} {name}[{index}]: {error}", event.id))
                    })?;
                }
            }
        }
        Ok(())
    }
}

pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    EventSet::from_slice(bytes).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[u8] = include_bytes!("../../fuzz/corpus/events_parse/example");

    #[test]
    fn event_set_round_trip() {
        let set = EventSet::from_slice(SAMPLE).unwrap();
        assert_eq!(
            EventSet::from_slice(set.to_toml().unwrap().as_bytes()).unwrap(),
            set
        );
        validate(b"format = 1\nevent = []").unwrap();
    }

    #[test]
    fn rejects_malformed_and_oversized_sets() {
        assert!(matches!(validate(&vec![b' '; MAX_BYTES + 1]), Err(Error::Size)));
        assert!(validate(b"format = 1\n[[event]]\nid = 1\ndo = [{ op =").is_err());
        for bad in [
            "id = 1\n[[event]]\nid = 1",
            "id = 1\nextra = true",
            "id = 1\ndo = [{op = 'walk'}]",
            "id = 1\ndo = [{op = 'stop', extra = true}]",
            "id = 1\nwhen = [{op = 'level', min = 4, max = 3}]",
            "id = 1\ndo = [{op = 'quest_counter', quest = 2, index = 4, add = 1}]",
        ] {
            assert!(
                validate(format!("format = 1\n[[event]]\n{bad}").as_bytes()).is_err(),
                "{bad}"
            );
        }
    }

    /// specs/48 NQS-022: `say` and `menu` take `sound` (u32, default 0).
    #[test]
    fn say_and_menu_take_a_u32_sound() {
        let event = |action: &str| format!("format = 1\n[[event]]\nid = 1\ndo = [{action}]");
        for good in [
            "{op = 'say', text = 'a.b', sound = 0}",
            "{op = 'say', text = 'a.b', sound = 4294967295}",
            "{op = 'menu', text = 'a.b', choices = [], sound = 0}",
            "{op = 'menu', text = 'a.b', choices = [{label = 'a.c'}], sound = 4294967295}",
        ] {
            let set = EventSet::from_slice(event(good).as_bytes()).unwrap();
            assert_eq!(
                EventSet::from_slice(set.to_toml().unwrap().as_bytes()).unwrap(),
                set,
                "{good}"
            );
        }
        for bad in [
            "{op = 'say', text = 'a.b', sound = -1}",
            "{op = 'say', text = 'a.b', sound = 4294967296}",
            "{op = 'say', text = 'a.b', sound = 'bell'}",
            "{op = 'say', text = 'a.b', sound = 1.5}",
            "{op = 'menu', text = 'a.b', choices = [], sound = -1}",
            "{op = 'menu', text = 'a.b', choices = [], sound = 4294967296}",
            "{op = 'menu', text = 'a.b', choices = [], sound = true}",
        ] {
            assert!(validate(event(bad).as_bytes()).is_err(), "{bad}");
        }
    }

    /// specs/48: `give_money`, `take_money` and `give_experience` each take one `amount` (u64).
    #[test]
    fn money_and_experience_actions_take_a_u64_amount() {
        let event = |action: &str| format!("format = 1\n[[event]]\nid = 1\ndo = [{action}]");
        for op in ["give_money", "take_money", "give_experience"] {
            for good in [0, 1, i64::MAX] {
                let action = format!("{{op = '{op}', amount = {good}}}");
                validate(event(&action).as_bytes()).unwrap_or_else(|e| panic!("{action}: {e:?}"));
            }
            for bad in ["amount = -1", "amount = 'ten'", "amount = 1.5", "count = 1"] {
                let action = format!("{{op = '{op}', {bad}}}");
                assert!(validate(event(&action).as_bytes()).is_err(), "{action}");
            }
        }
    }
}
