//! The crash report's view of the running client (SET-075): recorded when it changes, read only by the panic hook
//! (`cs_platform::crash`).

use cs_platform::crash;

use crate::front::Screen;

/// The settings a crash report gives as the display settings in effect (SET-010).
const DISPLAY_KEYS: [&str; 9] = [
    "video.window_mode",
    "video.resolution",
    "video.monitor",
    "video.refresh_rate",
    "video.vsync",
    "video.frame_cap",
    "video.background_fps",
    "video.msaa",
    "ui.scale",
];

/// Once per frame: the frame number, the screen and, in the world, the zone. Two relaxed stores, and a third
/// with two loads for an unchanged screen.
pub(crate) fn frame(number: u64, screen: Screen, zone: Option<u16>) {
    let context = crash::context();
    context.set_frame(number);
    context.set_screen(screen.name());
    context.set_zone(zone.filter(|_| screen == Screen::World).map(u32::from));
}

/// After the settings change: the display settings in effect.
pub(crate) fn display<'a>(value: impl Fn(&str) -> Option<&'a toml::Value>) {
    crash::context().set_display(describe_display(value));
}

/// `key=value` for each display setting that has a value, separated by spaces.
fn describe_display<'a>(value: impl Fn(&str) -> Option<&'a toml::Value>) -> String {
    let mut out = String::new();
    for key in DISPLAY_KEYS {
        let Some(value) = value(key) else { continue };
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(key);
        out.push('=');
        match value.as_str() {
            Some(text) => out.push_str(text),
            None => out.push_str(&value.to_string()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// SET-075: the display settings in effect are written as `key=value`, and settings without a value are left
    /// out rather than guessed.
    #[test]
    fn set_075_display_settings_are_described_from_the_settings_in_effect() {
        let values: BTreeMap<&str, toml::Value> = [
            ("video.window_mode", toml::Value::String("borderless".into())),
            (
                "video.resolution",
                toml::Value::Array(vec![toml::Value::Integer(1920), toml::Value::Integer(1080)]),
            ),
            ("video.vsync", toml::Value::Boolean(false)),
            ("video.frame_cap", toml::Value::Integer(144)),
            ("audio.volume", toml::Value::Integer(50)),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            describe_display(|key| values.get(key)),
            "video.window_mode=borderless video.resolution=[1920, 1080] video.vsync=false video.frame_cap=144"
        );
        assert_eq!(describe_display(|_| None), "");
    }
}
