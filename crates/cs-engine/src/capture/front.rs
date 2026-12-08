//! Front replay, frame alignment and variation fields (REF-014, REF-018, REF-019).

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Front {
    #[serde(default)]
    pub stub: toml::Table,
    #[serde(default)]
    pub actions: Vec<Action>,
    pub cursor: Option<[i32; 2]>,
    pub at: Option<At>,
    pub loading_window: Option<String>,
    pub state: Option<State>,
}

// Keep credentials and typed input out of manifest debug output.
impl std::fmt::Debug for Front {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Front").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    #[serde(default)]
    pub wait: f64,
    pub action: Option<String>,
    #[serde(default)]
    pub args: toml::Table,
    pub input: Option<String>,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Action")
            .field("wait", &self.wait)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub enum Event {
    Launch,
    Action,
    Screen(String),
    Window(String),
}

impl TryFrom<String> for Event {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "launch" | "start" => Ok(Self::Launch),
            "action" => Ok(Self::Action),
            _ => match value.split_once(':') {
                Some(("screen", name)) if !name.is_empty() => Ok(Self::Screen(name.into())),
                Some(("window", name)) if !name.is_empty() => Ok(Self::Window(name.into())),
                _ => Err(format!("unknown capture event {value:?}")),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Align {
    pub event: Event,
    pub t: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct At {
    pub event: Event,
    pub dt: f64,
    #[serde(default)]
    pub within: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum State {
    Splash { group: usize, opacity: f64 },
    CreateSlide { lead_x: i32, counter: Option<u32> },
    Loading(Loading),
    Intro { chars: u32 },
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loading {
    #[serde(deserialize_with = "phase")]
    pub phase: crate::loading::LoadingPhase,
    pub percent: Option<u8>,
    pub page: Option<u64>,
    pub count: Option<u8>,
}

fn phase<'de, D: serde::Deserializer<'de>>(de: D) -> Result<crate::loading::LoadingPhase, D::Error> {
    let name = String::deserialize(de)?;
    crate::loading::LoadingPhase::named(&name)
        .ok_or_else(|| serde::de::Error::custom(format!("unknown loading phase {name}")))
}

impl State {
    pub(super) fn validate(self) -> Result<(), String> {
        use crate::loading::LoadingPhase::WorldData;
        match self {
            Self::Splash { group, opacity } if group == 0 || !(0.0..=1.0).contains(&opacity) => {
                Err("splash state requires group >= 1 and opacity in 0..=1".into())
            }
            Self::Loading(loading) => {
                let valid = if loading.phase == WorldData {
                    matches!(
                        (loading.percent, loading.page, loading.count),
                        (None, Some(1..), Some(1..=100))
                    )
                } else {
                    matches!(
                        (loading.percent, loading.page, loading.count),
                        (Some(0..=100), None, None)
                    )
                };
                if valid {
                    Ok(())
                } else {
                    Err("loading state needs a percent or a world_data page and count".into())
                }
            }
            _ => Ok(()),
        }
    }
}

impl At {
    pub(super) fn validate(&self) -> Result<(), String> {
        signed_time(self.dt)?;
        super::model::tick_at(self.within)?;
        Ok(())
    }
}

pub(super) fn signed_time(time: f64) -> Result<(), String> {
    super::model::tick_at(time.abs())?;
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vary {
    pub runs: u32,
    pub tile: u32,
    pub pixels: u32,
    pub why: String,
}

impl Default for Vary {
    fn default() -> Self {
        Self {
            runs: 4,
            tile: 32,
            pixels: 8,
            why: String::new(),
        }
    }
}

impl Vary {
    pub(super) fn validate(&self) -> Result<(), String> {
        if !(1..=32).contains(&self.runs) || self.tile == 0 || self.pixels == 0 || self.why.trim().is_empty()
        {
            return Err("vary requires 1..=32 runs, positive tile and pixels, and why".into());
        }
        Ok(())
    }
}
