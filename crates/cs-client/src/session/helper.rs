//! Client-local helper and guide payloads (specs/32, 0x0E00).

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TownCode {
    Ok,
    Dead,
    NotAllowed,
    Busy,
    Cooldown,
    Stunned,
    Zone,
    Hp,
    NoPoint,
    Other,
}
