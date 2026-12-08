use std::{fmt, io};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};

use crate::{Error, Limit, Limits};

pub(crate) fn encode_manifest_json(value: &impl Serialize, limits: &Limits) -> Result<Vec<u8>, Error> {
    let mut length = JsonLength::default();
    serde_json::to_writer(&mut length, value)?;
    Limit::ManifestSize.check(length.0, limits.max_manifest_size)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(length.0).unwrap_or(usize::MAX))?;
    serde_json::to_writer(&mut bytes, value)?;
    Ok(bytes)
}

#[derive(Default)]
struct JsonLength(u64);

impl io::Write for JsonLength {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len() as u64);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Serde's struct derives also accept positional arrays. The manifest schema uses objects.
pub(crate) struct JsonObject<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for JsonObject<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = JsonObject<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(JsonObject)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

pub(crate) fn deserialize_objects<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectsVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectsVisitor<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an array of JSON objects")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
            let mut values = Vec::new();
            while let Some(JsonObject(value)) = seq.next_element()? {
                values.try_reserve(1).map_err(de::Error::custom)?;
                values.push(value);
            }
            Ok(values)
        }
    }

    deserializer.deserialize_seq(ObjectsVisitor(std::marker::PhantomData))
}

// Count entries on the borrowed JSON before constructing the manifest's vector.
pub(crate) fn check_array_count(bytes: &[u8], limit: Limit, maximum: usize) -> Result<(), Error> {
    #[derive(Deserialize, PartialEq)]
    #[serde(field_identifier, rename_all = "snake_case")]
    enum Key {
        Assets,
        Packages,
        #[serde(other)]
        Other,
    }

    struct Preflight {
        field: Key,
        maximum: usize,
        exceeded: bool,
    }

    impl<'de> DeserializeSeed<'de> for &mut Preflight {
        type Value = ();

        fn deserialize<D: Deserializer<'de>>(self, decoder: D) -> Result<(), D::Error> {
            decoder.deserialize_seq(self)
        }
    }

    impl<'de> Visitor<'de> for &mut Preflight {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a manifest object or entries array")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            while let Some(key) = map.next_key::<Key>()? {
                if key == self.field {
                    map.next_value_seed(&mut *self)?;
                } else {
                    _ = map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
            for _ in 0..self.maximum {
                if seq.next_element::<IgnoredAny>()?.is_none() {
                    return Ok(());
                }
            }
            self.exceeded = seq.next_element::<IgnoredAny>()?.is_some();
            if self.exceeded {
                return Err(de::Error::custom("too many manifest entries"));
            }
            Ok(())
        }
    }

    let field = if limit == Limit::AssetsPerPackage {
        Key::Assets
    } else {
        Key::Packages
    };
    let mut preflight = Preflight {
        field,
        maximum,
        exceeded: false,
    };
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let result = decoder.deserialize_map(&mut preflight);
    if preflight.exceeded {
        limit.check((maximum as u64).saturating_add(1), maximum as u64)?;
    }
    result?;
    decoder.end()?;
    Ok(())
}
