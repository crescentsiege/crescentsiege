use cs_profile::Profile;

/// Resolved collision and arrival profile settings (ZON-042 to ZON-050).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollisionSettings {
    pub max_cells: usize,
    pub step_up: Option<f32>,
    pub probe_height: f32,
    pub move_min_search: f32,
    pub move_margin: f32,
    pub camera_gap: f32,
    pub pick_length: f32,
    pub pick_steep: f32,
    pub arrival: ArrivalSettings,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArrivalSettings {
    pub check: bool,
    pub directions: u16,
    pub angle_step: f64,
    pub lift: f32,
    pub back: f32,
    pub push: f32,
    pub first_length: f32,
    pub length: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{file}: missing or invalid value for `{key}`")]
pub struct ProfileSettingError {
    pub file: &'static str,
    pub key: &'static str,
}

impl CollisionSettings {
    /// Reads an engine profile, including its resolved defaults.
    pub fn from_profile(profile: &Profile) -> Result<Self, ProfileSettingError> {
        let collision = ProfileGroup {
            profile,
            file: "profile/collision.toml",
        };
        let arrival = ProfileGroup {
            profile,
            file: "profile/arrival.toml",
        };
        let max_cells = profile
            .int("collision.max_cells")
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| collision.error("collision.max_cells"))? as usize;
        let step_key = "collision.step_up";
        let step_up = match profile.str(step_key) {
            Some("none") => None,
            Some(text) => Some(
                text.parse::<f64>()
                    .ok()
                    .filter(|value| (0.0..=f64::from(f32::MAX)).contains(value))
                    .ok_or_else(|| collision.error(step_key))? as f32,
            ),
            None => return Err(collision.error(step_key)),
        };
        Ok(Self {
            max_cells,
            step_up,
            probe_height: collision.distance("collision.probe_height")?,
            move_min_search: collision.distance("collision.move_min_search")?,
            move_margin: collision.distance("collision.move_margin")?,
            camera_gap: collision.distance("collision.camera_gap")?,
            pick_length: collision.distance("collision.pick_length")?,
            pick_steep: collision.float("collision.pick_steep", 0.0, 1.0)? as f32,
            arrival: ArrivalSettings {
                check: profile
                    .bool("arrival.check")
                    .ok_or_else(|| arrival.error("arrival.check"))?,
                directions: profile
                    .int("arrival.directions")
                    .and_then(|count| u16::try_from(count).ok())
                    .ok_or_else(|| arrival.error("arrival.directions"))?,
                angle_step: arrival.float("arrival.angle_step", -f64::from(f32::MAX), f64::from(f32::MAX))?,
                lift: arrival.distance("arrival.lift")?,
                back: arrival.distance("arrival.back")?,
                push: arrival.distance("arrival.push")?,
                first_length: arrival.distance("arrival.first_length")?,
                length: arrival.distance("arrival.length")?,
            },
        })
    }
}

struct ProfileGroup<'a> {
    profile: &'a Profile,
    file: &'static str,
}

impl ProfileGroup<'_> {
    fn float(&self, key: &'static str, min: f64, max: f64) -> Result<f64, ProfileSettingError> {
        self.profile
            .float(key)
            .filter(|value| (min..=max).contains(value))
            .ok_or_else(|| self.error(key))
    }

    fn distance(&self, key: &'static str) -> Result<f32, ProfileSettingError> {
        Ok(self.float(key, 0.0, f64::from(f32::MAX))? as f32)
    }

    fn error(&self, key: &'static str) -> ProfileSettingError {
        ProfileSettingError { file: self.file, key }
    }
}
