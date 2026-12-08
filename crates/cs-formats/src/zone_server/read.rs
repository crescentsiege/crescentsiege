use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{Error, IgnoredAny, SeqAccess, Visitor},
};

// TOML's tuple deserializer can leave surplus elements unread. Visit the sequence
// explicitly so each coordinate, range and shape has exactly its declared arity.
pub(super) fn array<'de, D: Deserializer<'de>, const N: usize>(de: D) -> Result<[f32; N], D::Error> {
    struct ExactLength<const N: usize>;

    impl<'de, const N: usize> Visitor<'de> for ExactLength<N> {
        type Value = [f32; N];

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "exactly {N} numbers")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<Self::Value, S::Error> {
            let mut numbers = [0.0; N];
            for (i, number) in numbers.iter_mut().enumerate() {
                *number = items
                    .next_element()?
                    .ok_or_else(|| S::Error::invalid_length(i, &self))?;
            }
            if items.next_element::<IgnoredAny>()?.is_some() {
                return Err(S::Error::custom(format_args!("expected exactly {N} numbers")));
            }
            Ok(numbers)
        }
    }

    de.deserialize_seq(ExactLength::<N>)
}

#[derive(Deserialize)]
struct Numbers<const N: usize>(#[serde(deserialize_with = "array")] [f32; N]);

pub(super) fn optional_array<'de, D: Deserializer<'de>, const N: usize>(
    de: D,
) -> Result<Option<[f32; N]>, D::Error> {
    Numbers::deserialize(de).map(|numbers| Some(numbers.0))
}

pub(super) fn arrays<'de, D: Deserializer<'de>, const N: usize>(de: D) -> Result<Vec<[f32; N]>, D::Error> {
    let arrays = Vec::<Numbers<N>>::deserialize(de)?;
    Ok(arrays.into_iter().map(|numbers| numbers.0).collect())
}

pub(super) fn symbol<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    let symbol = String::deserialize(de)?;
    T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(symbol))
}

pub(super) fn switches<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<super::Switch>, D::Error> {
    struct Switches;

    impl<'de> Visitor<'de> for Switches {
        type Value = Vec<super::Switch>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(formatter, "at most {} switches", super::MAX_SWITCHES)
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
            let mut switches = Vec::new();
            while switches.len() < super::MAX_SWITCHES {
                let Some(switch) = seq.next_element()? else {
                    return Ok(switches);
                };
                switches.push(switch);
            }
            if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::invalid_length(super::MAX_SWITCHES + 1, &self));
            }
            Ok(switches)
        }
    }

    de.deserialize_seq(Switches)
}

pub(super) const MAX_WEATHER_PRESETS: usize = 32;

pub(super) fn weather_presets<'de, D: Deserializer<'de>>(
    de: D,
) -> Result<Vec<super::WeatherPreset>, D::Error> {
    struct Presets;

    impl<'de> Visitor<'de> for Presets {
        type Value = Vec<super::WeatherPreset>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a limit of {MAX_WEATHER_PRESETS} weather presets")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut items: S) -> Result<Self::Value, S::Error> {
            if let Some(count) = items.size_hint()
                && count > MAX_WEATHER_PRESETS
            {
                return Err(S::Error::invalid_length(count, &self));
            }
            let mut presets = Vec::new();
            while presets.len() < MAX_WEATHER_PRESETS {
                let Some(preset) = items.next_element()? else {
                    return Ok(presets);
                };
                presets.push(preset);
            }
            if items.next_element::<IgnoredAny>()?.is_some() {
                return Err(S::Error::invalid_length(MAX_WEATHER_PRESETS + 1, &self));
            }
            Ok(presets)
        }
    }

    de.deserialize_seq(Presets)
}
