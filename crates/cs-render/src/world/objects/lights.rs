use cs_formats::environment::FogMeasure as EnvironmentFogMeasure;
use cs_formats::zone::Light as ZoneLight;
use cs_profile::{
    Profile,
    engine::zone::{DEFAULT_LIGHT_RANGE, LIGHT_RANGE},
};
use cs_world::{
    environment::{FogCurve, Frame, LightSource},
    zone::LightSlots,
};

use crate::material::MaterialDefaults;
use crate::passes::{ClassicFrame, ClassicRenderer, PassSettings};
use crate::shading::{
    Camera, Fog, FogMeasure, FogMode, Light, LightKind, LightingSettings, MAX_LIGHTS, Scene, Vec3,
};

/// WRN-060 slot updates are idempotent while membership in every light's range is unchanged.
#[derive(Debug)]
pub struct CachedLightSlots<'a> {
    slots: LightSlots<'a>,
    edges: Option<[Vec<f64>; 2]>,
    interval: [(f64, f64); 2],
    last_eye: Option<[f64; 2]>,
}

impl<'a> CachedLightSlots<'a> {
    pub fn from_profile(lights: &'a [ZoneLight], profile: &Profile) -> Self {
        let range = profile
            .float(LIGHT_RANGE)
            .map_or(DEFAULT_LIGHT_RANGE, |value| value as f32);
        Self::new(LightSlots::from_profile(lights, profile), lights, range)
    }

    fn new(slots: LightSlots<'a>, lights: &[ZoneLight], range: f32) -> Self {
        let edges = range.is_finite().then(|| {
            // The f32 subtraction in LightSlots rounds at the midpoint below range.
            // Keep exact and potentially rounded boundaries outside the reusable intervals.
            let threshold = (f64::from(range) + f64::from(range.next_down())) * 0.5;
            [0, 2].map(|axis| {
                let mut edges = Vec::new();
                if range > 0.0 {
                    for light in lights {
                        let [x, _, z] = light.position;
                        let centre = f64::from(if axis == 0 { x } else { z });
                        if centre.is_finite() {
                            edges.extend([centre - threshold, centre + threshold]);
                        }
                    }
                    edges.sort_unstable_by(f64::total_cmp);
                    edges.dedup();
                }
                edges
            })
        });
        Self {
            slots,
            edges,
            interval: [(0.0, 0.0); 2],
            last_eye: None,
        }
    }

    pub fn update(&mut self, eye: Vec3) {
        let position = [f64::from(eye.x), f64::from(eye.z)];
        let in_interval = position
            .iter()
            .zip(self.interval)
            .all(|(&point, (lo, hi))| lo < point && point < hi);
        if self.last_eye != Some(position) && !in_interval {
            self.slots.update(eye.to_array());
            self.interval = self
                .edges
                .as_ref()
                .filter(|_| position.iter().all(|v| v.is_finite()))
                .map_or([(0.0, 0.0); 2], |[x, z]| {
                    let [cx, cz] = position;
                    [stable_interval(x, cx), stable_interval(z, cz)]
                });
        }
        self.last_eye = Some(position);
    }

    pub fn slots(&self) -> &LightSlots<'a> {
        &self.slots
    }
}

fn stable_interval(edges: &[f64], point: f64) -> (f64, f64) {
    let right = edges.partition_point(|edge| *edge < point);
    let lo = right
        .checked_sub(1)
        .and_then(|left| edges.get(left))
        .map_or(f64::NEG_INFINITY, |edge| edge.next_up());
    let hi = edges.get(right).map_or(f64::INFINITY, |edge| edge.next_down());
    if lo < point && point < hi {
        (lo, hi)
    } else {
        (point, point)
    }
}

/// Classic lighting and fog assembled from one environment frame and the retained zone slots.
#[derive(Debug)]
pub struct SceneLighting {
    pub ambient: [f32; 3],
    pub fog: Fog,
    pub lights: Vec<Light>,
}

impl SceneLighting {
    /// Updates the zone assignment for this camera and copies the lights in physical slot order.
    pub fn new(environment: &Frame<'_>, zone: &mut LightSlots<'_>, eye: Vec3) -> Self {
        zone.update(eye.to_array());
        Self::from_slots(environment, zone)
    }

    /// Assemble the environment lights with an already updated zone assignment.
    pub fn from_slots(environment: &Frame<'_>, zone: &LightSlots<'_>) -> Self {
        let sky = environment.lights.map(|light| Light {
            kind: match light.source {
                LightSource::Directional { direction } => LightKind::Directional {
                    direction: direction.into(),
                },
                LightSource::Point {
                    position,
                    range,
                    attenuation,
                } => LightKind::Point {
                    position: position.map(|value| value as f32).into(),
                    range,
                    attenuation,
                },
            },
            diffuse: light.diffuse,
            ambient: light.ambient,
            specular: light.specular,
        });
        let vacancy = Light {
            kind: LightKind::Directional { direction: Vec3::Y },
            diffuse: [0.0; 3],
            ambient: [0.0; 3],
            specular: [0.0; 3],
        };
        let lights = sky
            .into_iter()
            .chain(zone.lights().map(|point| {
                point.map_or(vacancy, |point| Light {
                    kind: LightKind::Point {
                        position: point.position.into(),
                        range: point.range,
                        attenuation: point.attenuation,
                    },
                    diffuse: rgb(point.diffuse),
                    ambient: rgb(point.ambient),
                    specular: rgb(point.specular),
                })
            }))
            .take(MAX_LIGHTS)
            .collect();

        let [r, g, b, _] = environment.global_ambient.0;
        Self {
            ambient: unit_rgb([r, g, b]),
            fog: Fog {
                colour: unit_rgb(environment.fog.colour),
                mode: match environment.fog.curve {
                    FogCurve::Linear { start, end } => FogMode::Linear {
                        start: start as f32,
                        end: end as f32,
                    },
                    FogCurve::Exp { density } => FogMode::Exp { density },
                    FogCurve::Exp2 { density } => FogMode::Exp2 { density },
                },
                measure: match environment.fog.measure {
                    EnvironmentFogMeasure::Depth => FogMeasure::Depth,
                    EnvironmentFogMeasure::Range => FogMeasure::Range,
                },
            },
            lights,
        }
    }

    /// Begin the classic frame for a camera using the environment frame's effective far plane.
    pub fn begin_frame<'a>(
        &'a self,
        renderer: &'a mut ClassicRenderer,
        camera: Camera,
        lighting: LightingSettings,
        defaults: MaterialDefaults,
        passes: PassSettings,
    ) -> ClassicFrame<'a> {
        renderer.begin_frame_with_lights(
            Scene {
                camera,
                ambient: self.ambient,
                fog: Some(self.fog),
                lighting,
            },
            defaults,
            passes,
            &self.lights,
        )
    }
}

fn rgb([r, g, b, _]: [f32; 4]) -> [f32; 3] {
    [r, g, b]
}

fn unit_rgb(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|value| f32::from(value) / 255.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ENV-050 and REN-020: the sun, support and camera lights fill slots 0 to 2, the zone's slots follow.
    #[test]
    fn env_050_slots_hold_sun_support_camera_then_zone_lights() {
        use cs_world::environment::{
            Camera as EnvironmentCamera, Environment, PresentationRandom, Settings, ZoneHolds,
        };
        let settings = Settings::default();
        let bytes = include_bytes!("../../../../cs-world/tests/environment/fixture.csenv");
        let asset =
            cs_formats::environment::parse("fixture.csenv", bytes, settings.clock.day_length).unwrap();
        let environment = Environment::load(
            asset,
            settings,
            0.0,
            ZoneHolds::default(),
            None,
            EnvironmentCamera {
                eye: [0.0; 3],
                look_at: [0.0, 0.0, -1.0],
                player: None,
            },
            &mut PresentationRandom::new(0),
        )
        .unwrap();
        let frame = environment.frame(40.0);
        let point = |x, diffuse| ZoneLight {
            position: [x, 1.0, -2.5],
            diffuse,
            specular: [0.0; 4],
            ambient: [0.0; 4],
            range: 5.0,
            attenuation: [1.0, 0.0, 0.0],
        };
        let zone = [
            point(-6.0, [0.8, 0.1, 0.2, 1.0]),
            point(2.0, [0.2, 0.7, 0.3, 1.0]),
        ];
        let mut slots = LightSlots::new(&zone, 2, 10.0);
        let lighting = SceneLighting::new(&frame, &mut slots, Vec3::ZERO);
        assert_eq!(lighting.lights.len(), 5);
        assert!(matches!(lighting.lights[0].kind, LightKind::Directional { .. }));
        assert!(matches!(lighting.lights[1].kind, LightKind::Directional { .. }));
        assert!(matches!(lighting.lights[2].kind, LightKind::Point { .. }));
        assert!(
            lighting.lights[..3]
                .iter()
                .all(|light| light.specular == [0.0; 3])
        );
        assert_eq!(lighting.lights[3].diffuse, [0.8, 0.1, 0.2]);
        assert_eq!(lighting.lights[4].diffuse, [0.2, 0.7, 0.3]);

        // An empty zone slot keeps its place as a black light; later slots do not move up.
        let moved = SceneLighting::new(&frame, &mut slots, Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(slots.indices(), [None, Some(1)]);
        assert_eq!(moved.lights.len(), 5);
        assert_eq!(moved.lights[3].diffuse, [0.0; 3]);
        assert_eq!(moved.lights[4].diffuse, [0.2, 0.7, 0.3]);
        assert!(moved.lights.len() <= MAX_LIGHTS);
    }

    // WRN-060 / T-ZON-09. Crossing a range edge releases slots without reshuffling retained lights.
    #[test]
    fn cached_assignment_matches_slot_updates_at_rounded_boundaries() {
        let light = |x, z| ZoneLight {
            position: [x, 0.0, z],
            diffuse: [1.0; 4],
            specular: [0.0; 4],
            ambient: [0.0; 4],
            range: 100.0,
            attenuation: [1.0, 0.0, 0.0],
        };
        let lights = [
            light(-2.0, 0.0),
            light(0.0, 0.0),
            light(2.0, 0.0),
            light(1.0, 2.0),
        ];
        let range = 4.0_f32;
        let mut original = LightSlots::new(&lights, 2, range);
        let mut cached = CachedLightSlots::new(LightSlots::new(&lights, 2, range), &lights, range);
        for z in [
            -4.0,
            (-4.0_f32).next_up(),
            0.0,
            range.next_down(),
            range,
            6.0,
            1.0,
        ] {
            for x in (-7..=7).chain((-7..=7).rev()).flat_map(|x| {
                let x = x as f32;
                [x.next_down(), x, x.next_up()]
            }) {
                let eye = Vec3::new(x, 10.0, z);
                original.update(eye.to_array());
                cached.update(eye);
                assert_eq!(cached.slots().indices(), original.indices(), "at {eye:?}");
            }
        }
    }
}
