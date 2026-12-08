use std::{f32::consts::PI, str::FromStr};

use serde::de::DeserializeOwned;
use toml::{Table, Value};

use super::*;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{file}: key `{key}`: {message}")]
pub struct Error {
    pub file: String,
    pub key: String,
    pub message: String,
}

/// Parses and validates an asset against the active profile's day length.
pub fn parse(file: &str, bytes: &[u8], day_length: u32) -> Result<Environment, Error> {
    let document_error = |message: String| Error {
        file: file.into(),
        key: "<document>".into(),
        message,
    };
    let source = std::str::from_utf8(bytes).map_err(|err| document_error(err.to_string()))?;
    let document = Table::from_str(source).map_err(|err| document_error(err.to_string()))?;
    let mut root = Fields::new(file, String::new(), document);
    let format = root.required("format")?;
    let format = root.check("format", format, |v| *v == FORMAT_VERSION, "expected version 1")?;
    let sky = sky(root.section("sky")?)?;
    let initial = initial(root.section("initial")?, &sky)?;
    let changes = root.records("change", 0..=1024, |fields| change(fields, &sky, day_length))?;
    let lights = lights(root.section("lights")?)?;
    let fog = fog(root.section("fog")?)?;
    let weather = weather(root.section("weather")?, &sky)?;
    root.finish()?;
    Ok(Environment {
        format,
        sky,
        initial,
        changes,
        lights,
        fog,
        weather,
    })
}

pub fn validate(file: &str, bytes: &[u8], day_length: u32) -> Result<(), Error> {
    parse(file, bytes, day_length).map(|_| ())
}

struct Fields<'a> {
    file: &'a str,
    path: String,
    table: Table,
}

impl<'a> Fields<'a> {
    fn new(file: &'a str, path: String, table: Table) -> Self {
        Self { file, path, table }
    }

    fn path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.into()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    fn error(&self, key: &str, message: impl Into<String>) -> Error {
        Error {
            file: self.file.into(),
            key: self.path(key),
            message: message.into(),
        }
    }

    fn check<T>(
        &self,
        key: &str,
        value: T,
        valid: impl FnOnce(&T) -> bool,
        message: &str,
    ) -> Result<T, Error> {
        if valid(&value) {
            Ok(value)
        } else {
            Err(self.error(key, message))
        }
    }

    fn optional<T: DeserializeOwned>(&mut self, key: &str) -> Result<Option<T>, Error> {
        self.table
            .remove(key)
            .map(|value| {
                value
                    .try_into()
                    .map_err(|err: toml::de::Error| self.error(key, err.to_string()))
            })
            .transpose()
    }

    fn required<T: DeserializeOwned>(&mut self, key: &str) -> Result<T, Error> {
        self.optional(key)?.ok_or_else(|| self.error(key, "required key"))
    }

    fn take<T: DeserializeOwned>(&mut self, key: &str, default: T) -> Result<T, Error> {
        Ok(self.optional(key)?.unwrap_or(default))
    }

    fn section(&mut self, key: &str) -> Result<Self, Error> {
        let table = self.optional(key)?.unwrap_or_default();
        Ok(Self::new(self.file, self.path(key), table))
    }

    fn optional_section<T>(
        &mut self,
        key: &str,
        parse: impl FnOnce(Self) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.optional(key)?
            .map(|table| parse(Self::new(self.file, self.path(key), table)))
            .transpose()
    }

    fn records<T>(
        &mut self,
        key: &str,
        range: std::ops::RangeInclusive<usize>,
        mut parse: impl FnMut(Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let values: Vec<Value> = self.optional(key)?.unwrap_or_default();
        self.check(
            key,
            values.len(),
            |n| range.contains(n),
            &format!("expected {}–{} entries", range.start(), range.end()),
        )?;
        values
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let item = format!("{key}[{index}]");
                let Value::Table(table) = value else {
                    return Err(self.error(&item, "expected a table"));
                };
                parse(Self::new(self.file, self.path(&item), table))
            })
            .collect()
    }

    fn number(&mut self, key: &str, default: f32, min: f32, max: f32) -> Result<f32, Error> {
        let value = self.take(key, default)?;
        self.check(
            key,
            value,
            |v| (min..=max).contains(v),
            &format!("expected a number in {min}–{max}"),
        )
    }

    fn numbers<const N: usize>(
        &mut self,
        key: &str,
        default: [f32; N],
        min: f32,
        max: f32,
    ) -> Result<[f32; N], Error>
    where
        [f32; N]: DeserializeOwned,
    {
        let values = self.take(key, default)?;
        self.check(
            key,
            values,
            |v| v.iter().all(|n| (min..=max).contains(n)),
            &format!("expected numbers in {min}–{max}"),
        )
    }

    fn ordered(&self, key: &str, pair: [f32; 2], min: f32, max: f32) -> Result<[f32; 2], Error> {
        let [low, high] = pair;
        self.check(
            key,
            pair,
            |_| min <= low && low <= high && high <= max,
            &format!("expected an ordered pair in {min}–{max}"),
        )
    }

    fn asset(&mut self, key: &str) -> Result<String, Error> {
        let id: String = self.required(key)?;
        self.check(
            key,
            id,
            |s| crate::table::ids::is_valid_asset_id(s),
            "expected an asset ID",
        )
    }

    fn assets(&mut self, key: &str, max: usize) -> Result<Vec<String>, Error> {
        let ids: Vec<String> = self.required(key)?;
        self.check(
            key,
            ids.len(),
            |n| (1..=max).contains(n),
            &format!("expected 1–{max} asset IDs"),
        )?;
        for (index, id) in ids.iter().enumerate() {
            if !crate::table::ids::is_valid_asset_id(id) {
                return Err(self.error(&format!("{key}[{index}]"), "expected an asset ID"));
            }
        }
        Ok(ids)
    }

    fn textures(&self, key: &str, indices: [u8; 2], sky: &Sky) -> Result<[u8; 2], Error> {
        self.check(
            key,
            indices,
            |v| v.iter().all(|i| usize::from(*i) < sky.clouds.len()),
            "index outside sky.clouds",
        )
    }

    fn finish(self) -> Result<(), Error> {
        if let Some((key, _)) = self.table.iter().next() {
            return Err(self.error(key, "unknown or unused key"));
        }
        Ok(())
    }
}

const MAX: f32 = f32::MAX;
const POSITIVE: f32 = f32::MIN_POSITIVE;

fn sky(mut f: Fields<'_>) -> Result<Sky, Error> {
    let sky = Sky {
        sun_disc: f.asset("sun_disc")?,
        sun_glow: f.asset("sun_glow")?,
        sun_flare: f.asset("sun_flare")?,
        moon: f.asset("moon")?,
        moon_grid: f.take("moon_grid", [6, 4])?,
        moon_size: f.number("moon_size", 0.2, 0.0, 1.0)?,
        moon_offset: f.number("moon_offset", PI, -MAX, MAX)?,
        moon_phase_per_month: f.take("moon_phase_per_month", 30)?,
        sun_offset: f.number("sun_offset", 3.0 * PI / 2.0, -MAX, MAX)?,
        clouds: f.assets("clouds", 16)?,
        cloud_rotation: f.number("cloud_rotation", 0.0, -MAX, MAX)?,
        cloud_scroll: f.take("cloud_scroll", [[0.005, 0.015], [0.015, 0.025]])?,
        cloud_scroll_step: f.number("cloud_scroll_step", 0.05, POSITIVE, MAX)?,
        stars_max: f.take("stars_max", 200)?,
    };
    f.check(
        "moon_grid",
        sky.moon_grid,
        |v| !v.contains(&0),
        "both dimensions must be positive",
    )?;
    f.check(
        "stars_max",
        sky.stars_max,
        |v| (1..=4096).contains(v),
        "expected 1–4096",
    )?;
    f.check(
        "cloud_scroll",
        sky.cloud_scroll,
        |v| v.iter().flatten().all(|n| n.is_finite()),
        "expected finite numbers",
    )?;
    f.finish()?;
    Ok(sky)
}

fn initial(mut f: Fields<'_>, sky: &Sky) -> Result<Initial, Error> {
    let initial = Initial {
        sky_colour: f.take("sky_colour", Colour::WHITE)?,
        fog_colour: f.take("fog_colour", Colour::WHITE)?,
        sun_disc: sun_part(f.section("sun_disc")?)?,
        sun_glow: sun_part(f.section("sun_glow")?)?,
        sun_flare: sun_part(f.section("sun_flare")?)?,
        cloud_colour_1: f.take("cloud_colour_1", Colour::WHITE)?,
        cloud_colour_2: f.take("cloud_colour_2", Colour::WHITE)?,
        cloud_textures: f.take("cloud_textures", [0, 1])?,
        light_sun: light_colours(f.section("light_sun")?)?,
        light_support: light_colours(f.section("light_support")?)?,
        light_camera: light_colours(f.section("light_camera")?)?,
        stars: f.take("stars", 0)?,
        moon_phase: f.take("moon_phase", 0)?,
    };
    f.textures("cloud_textures", initial.cloud_textures, sky)?;
    f.check(
        "stars",
        initial.stars,
        |v| *v <= sky.stars_max,
        "exceeds sky.stars_max",
    )?;
    f.finish()?;
    Ok(initial)
}

fn sun_part(mut f: Fields<'_>) -> Result<SunPart, Error> {
    let part = SunPart {
        colour: f.take("colour", Colour::WHITE)?,
        size: f.number("size", 0.0, 0.0, 1.0)?,
    };
    f.finish()?;
    Ok(part)
}

fn light_colours(mut f: Fields<'_>) -> Result<LightColours, Error> {
    let colours = LightColours {
        diffuse: f.take("diffuse", Colour::WHITE)?,
        ambient: f.take("ambient", Colour::WHITE)?,
    };
    f.finish()?;
    Ok(colours)
}

fn clock_time(text: &str) -> Option<u32> {
    let digit = |b: u8| char::from(b).to_digit(10);
    let component = |a, b| Some(digit(a)? * 10 + digit(b)?);
    let (hour, minute, second) = match *text.as_bytes() {
        [h, hh, b':', m, mm] => (component(h, hh)?, component(m, mm)?, 0),
        [h, hh, b':', m, mm, b':', s, ss] => (component(h, hh)?, component(m, mm)?, component(s, ss)?),
        _ => return None,
    };
    (hour < 24 && minute < 60 && second < 60).then_some(hour * 3600 + minute * 60 + second)
}

fn required_size(f: &mut Fields<'_>) -> Result<f32, Error> {
    let size = f.required("size")?;
    f.check(
        "size",
        size,
        |v| (0.0..=1.0).contains(v),
        "expected a viewport fraction in 0–1",
    )
}

fn change(mut f: Fields<'_>, sky: &Sky, day_length: u32) -> Result<Change, Error> {
    let at: Value = f.required("at")?;
    let at = match at {
        Value::Integer(s) => u32::try_from(s)
            .ok()
            .filter(|s| *s < day_length)
            .map(ScheduleTime::Seconds),
        Value::String(s) => clock_time(&s).map(ScheduleTime::Clock),
        _ => None,
    }
    .ok_or_else(|| {
        f.error(
            "at",
            "expected HH:MM, HH:MM:SS or nonnegative integer seconds below time.day_length",
        )
    })?;
    let duration = f.required("duration")?;
    f.check(
        "duration",
        duration,
        |v| (0.0..=MAX).contains(v),
        "expected finite nonnegative seconds",
    )?;
    let label = f.optional("label")?;
    let target = match f.required("kind")? {
        ChangeKind::SkyColour => Target::SkyColour {
            colour: f.required("colour")?,
        },
        ChangeKind::FogColour => Target::FogColour {
            colour: f.required("colour")?,
        },
        ChangeKind::Stars => Target::Stars {
            count: f.required("count")?,
        },
        ChangeKind::MoonPhase => Target::MoonPhase,
        ChangeKind::SunDisc => Target::SunDisc {
            colour: f.required("colour")?,
            size: required_size(&mut f)?,
        },
        ChangeKind::SunGlow => Target::SunGlow {
            colour: f.required("colour")?,
            size: required_size(&mut f)?,
        },
        ChangeKind::SunFlare => Target::SunFlare {
            colour: f.required("colour")?,
            size: required_size(&mut f)?,
        },
        ChangeKind::CloudColour1 => Target::CloudColour1 {
            colour: f.required("colour")?,
        },
        ChangeKind::CloudColour2 => Target::CloudColour2 {
            colour: f.required("colour")?,
        },
        ChangeKind::CloudTextures => {
            let textures = f.required("textures")?;
            Target::CloudTextures {
                textures: f.textures("textures", textures, sky)?,
            }
        }
        ChangeKind::LightSun => Target::LightSun {
            colour: f.required("colour")?,
            ambient: f.required("ambient")?,
        },
        ChangeKind::LightSupport => Target::LightSupport {
            colour: f.required("colour")?,
            ambient: f.required("ambient")?,
        },
        ChangeKind::LightCamera => Target::LightCamera {
            colour: f.required("colour")?,
            ambient: f.required("ambient")?,
        },
    };
    f.finish()?;
    Ok(Change {
        at,
        duration,
        label,
        target,
    })
}

fn lights(mut f: Fields<'_>) -> Result<Lights, Error> {
    let lights = Lights {
        sun_base: f.numbers("sun_base", [-1.0, 0.0, -1.0], -MAX, MAX)?,
        support_direction: f.numbers("support_direction", [2.0, -3.0, -2.0], -MAX, MAX)?,
        camera_offset: f.numbers("camera_offset", [5.0, 3.0, -5.0], -MAX, MAX)?,
        camera_range: f.number("camera_range", 32.0, 0.0, MAX)?,
        camera_attenuation: f.numbers("camera_attenuation", [1.0, 0.0, 0.0], 0.0, MAX)?,
        ambient: f.take("ambient", Colour::BLACK)?,
        lightning: lightning(f.section("lightning")?)?,
    };
    for (key, direction) in [
        ("sun_base", lights.sun_base),
        ("support_direction", lights.support_direction),
    ] {
        f.check(
            key,
            direction,
            |v| v.iter().any(|c| *c != 0.0),
            "direction must be nonzero",
        )?;
    }
    f.finish()?;
    Ok(lights)
}

fn lightning(mut f: Fields<'_>) -> Result<Lightning, Error> {
    let duration = f.number("duration", 2.0, POSITIVE, MAX)?;
    let split = f.number("split", 1.6, POSITIVE, duration.next_down())?;
    let gain = f.numbers("gain", [0.4, 0.5, 1.0], 0.0, 1.0)?;
    f.finish()?;
    Ok(Lightning {
        duration,
        split,
        gain,
    })
}

fn fog(mut f: Fields<'_>) -> Result<Fog, Error> {
    let fog = Fog {
        mode: f.take("mode", FogMode::Linear)?,
        start: f.number("start", 0.1, 0.0, 1.0)?,
        density: f.number("density", 0.0, 0.0, MAX)?,
        measure: f.take("measure", FogMeasure::Range)?,
    };
    f.finish()?;
    Ok(fog)
}

fn weather(mut f: Fields<'_>, sky: &Sky) -> Result<Weather, Error> {
    let weather = Weather {
        box_size: f.number("box", 20.0, POSITIVE, MAX)?,
        fade_in: f.number("fade_in", 10.0, 0.0, MAX)?,
        fade_out: f.number("fade_out", 3.0, 0.0, MAX)?,
        max_particles: f.take("max_particles", 20_000)?,
        visibility_min: f.number("visibility_min", 0.25, 0.0, 1.0)?,
        visibility_ease: f.number("visibility_ease", 5.0, POSITIVE, MAX)?,
        change_delay: f.number("change_delay", 10.0, 0.0, MAX)?,
        change_duration: f.number("change_duration", 10.0, 0.0, MAX)?,
        restore_duration: f.number("restore_duration", 10.0, 0.0, MAX)?,
        restore: f.take("restore", DEFAULT_RESTORE.to_vec())?,
        restore_size: f.number("restore_size", 0.1, 0.0, 1.0)?,
        darken_sky: f.numbers("darken_sky", [0.5, 0.003], 0.0, MAX)?,
        darken_light: f.number("darken_light", 0.8, 0.0, 1.0)?,
        darken_clouds: f.numbers("darken_clouds", [0.75, 0.5], 0.0, MAX)?,
        rain_colours: f.take(
            "rain_colours",
            [Colour([191, 191, 191, 0]), Colour([191, 191, 191, 128])],
        )?,
        snow_texture: f.asset("snow_texture")?,
        snow_address: f.take("snow_address", SnowAddress::Clamp)?,
        snow_border: f.take("snow_border", Colour::TRANSPARENT)?,
        snow_circle: f.numbers("snow_circle", [1.0, 0.1 * PI], -MAX, MAX)?,
        petal_textures: f.assets("petal_textures", 8)?,
        petal_spin: f.number("petal_spin", 0.5 * PI, -MAX, MAX)?,
        petal_reshape: f.number("petal_reshape", 0.09, POSITIVE, MAX)?,
        petal_drift: petal_drift(f.section("petal_drift")?)?,
        petal_gust: petal_gust(f.section("petal_gust")?)?,
        clouds: f.records("clouds", 0..=16, |entry| weather_clouds(entry, sky))?,
        presets: f.records("preset", 1..=32, preset)?,
    };
    f.check(
        "max_particles",
        weather.max_particles,
        |v| *v <= 65_536,
        "expected at most 65,536",
    )?;
    let [radius, _] = weather.snow_circle;
    f.check("snow_circle", radius, |v| *v >= 0.0, "radius must be nonnegative")?;
    for (index, pair) in weather.clouds.windows(2).enumerate() {
        if let [before, after] = pair
            && before.above <= after.above
        {
            return Err(f.error(
                &format!("clouds[{}].above", index + 1),
                "thresholds must be in decreasing order",
            ));
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut base = false;
    for (index, preset) in weather.presets.iter().enumerate() {
        if !ids.insert(preset.id) {
            return Err(f.error(&format!("preset[{index}].id"), "duplicate preset ID"));
        }
        if preset.role == Role::Base && std::mem::replace(&mut base, true) {
            return Err(f.error(
                &format!("preset[{index}].role"),
                "exactly one base preset is required",
            ));
        }
    }
    if !base {
        return Err(f.error("preset.role", "exactly one base preset is required"));
    }
    f.finish()?;
    Ok(weather)
}

fn petal_drift(mut f: Fields<'_>) -> Result<PetalDrift, Error> {
    let interval = f.take("interval", [1.0, 2.0])?;
    let drift = PetalDrift {
        interval: f.ordered("interval", interval, POSITIVE, MAX)?,
        step: f.number("step", 0.2, 0.0, MAX)?,
        steps: f.take("steps", 10)?,
        rise: f.number("rise", -0.01, -MAX, MAX)?,
        rise_steps: f.take("rise_steps", 5)?,
    };
    f.check("steps", drift.steps, |v| *v > 0, "expected at least one step")?;
    f.check(
        "rise_steps",
        drift.rise_steps,
        |v| *v > 0,
        "expected at least one step",
    )?;
    f.finish()?;
    Ok(drift)
}

fn petal_gust(mut f: Fields<'_>) -> Result<PetalGust, Error> {
    let interval = f.take("interval", [15.0, 20.0])?;
    let strength = f.take("strength", [2.0, 4.0])?;
    let gust = PetalGust {
        interval: f.ordered("interval", interval, POSITIVE, MAX)?,
        duration: f.number("duration", 8.0, POSITIVE, MAX)?,
        strength: f.ordered("strength", strength, 0.0, MAX)?,
        strength_step: f.number("strength_step", 0.2, POSITIVE, MAX)?,
    };
    f.finish()?;
    Ok(gust)
}

fn weather_clouds(mut f: Fields<'_>, sky: &Sky) -> Result<WeatherClouds, Error> {
    let above = f.required("above")?;
    let textures = f.required("textures")?;
    let clouds = WeatherClouds {
        above: f.check(
            "above",
            above,
            |v| (-1.0..=100.0).contains(v),
            "expected a threshold in −1–100",
        )?,
        textures: f.textures("textures", textures, sky)?,
    };
    f.finish()?;
    Ok(clouds)
}

fn preset(mut f: Fields<'_>) -> Result<Preset, Error> {
    let id = f.required("id")?;
    let intensity = f.take("intensity", [0.0, 100.0])?;
    let lightning = f.optional("lightning")?;
    let preset = Preset {
        id: f.check("id", id, |v| *v != 0, "expected an ID in 1–255")?,
        role: f.required("role")?,
        intensity: f.ordered("intensity", intensity, 0.0, 100.0)?,
        scale: f.number("scale", 0.01, 0.0, MAX)?,
        visibility: f.numbers("visibility", [1.0, 0.0], -MAX, MAX)?,
        rain: f.optional_section("rain", rain)?,
        snow: f.optional_section("snow", snow)?,
        petals: f.optional_section("petals", petals)?,
        lightning: lightning
            .map(|interval| f.ordered("lightning", interval, POSITIVE, MAX))
            .transpose()?,
    };
    f.finish()?;
    Ok(preset)
}

fn coefficients(f: &mut Fields<'_>, key: &str) -> Result<[f32; 2], Error> {
    let pair: [f32; 2] = f.required(key)?;
    f.check(
        key,
        pair,
        |v| v.iter().all(|n| n.is_finite()),
        "expected finite coefficients",
    )
}

fn rain(mut f: Fields<'_>) -> Result<Rain, Error> {
    let rain = Rain {
        density: coefficients(&mut f, "density")?,
        fall: coefficients(&mut f, "fall")?,
        drift: coefficients(&mut f, "drift")?,
        drift_random: coefficients(&mut f, "drift_random")?,
        length: coefficients(&mut f, "length")?,
    };
    f.finish()?;
    Ok(rain)
}

fn snow(mut f: Fields<'_>) -> Result<Snow, Error> {
    let snow = Snow {
        density: coefficients(&mut f, "density")?,
        fall: coefficients(&mut f, "fall")?,
        drift: coefficients(&mut f, "drift")?,
        drift_random: coefficients(&mut f, "drift_random")?,
        size: coefficients(&mut f, "size")?,
    };
    f.finish()?;
    Ok(snow)
}

fn petals(mut f: Fields<'_>) -> Result<Petals, Error> {
    let petals = Petals {
        density: coefficients(&mut f, "density")?,
        size: coefficients(&mut f, "size")?,
        fall: coefficients(&mut f, "fall")?,
    };
    f.finish()?;
    Ok(petals)
}
