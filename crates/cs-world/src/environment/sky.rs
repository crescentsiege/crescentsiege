use std::f64::consts::TAU;

use cs_formats::environment::{Colour, Initial, LightColours, Sky, SunPart, Target};
use glam::DVec3;

use super::{Interpolator, interpolate::Mix, random::Pcg32};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Star {
    pub position: [f32; 3],
    pub colour: Colour,
}

pub(super) fn stars(max: u16, random: &mut Pcg32) -> Vec<Star> {
    (0..u32::from(max))
        .map(|i| {
            let p = loop {
                let mut sample = || f64::from(random.integer(10_000)) / 1000.0;
                let p = DVec3::new(sample() - 5.0, sample() - 2.0, sample() - 5.0);
                if p.length_squared() >= 4.0 {
                    break p;
                }
            };
            Star {
                position: p.as_vec3().to_array(),
                colour: Colour([255, 255, 255, (255 - 127 * i / u32::from(max)) as u8]),
            }
        })
        .collect()
}

pub(super) fn angles(time: f64, day_length: u32, sky: &Sky) -> [f64; 2] {
    let sun = TAU * time / f64::from(day_length) + f64::from(sky.sun_offset);
    [sun, sun + f64::from(sky.moon_offset)]
}

pub(super) fn direction(angle: f64) -> [f32; 3] {
    let (sin, cos) = angle.sin_cos();
    [cos as f32, sin as f32, 0.0]
}

#[derive(Clone, Copy, Debug)]
struct StarTransition {
    target: u16,
    step: f64,
    elapsed: f64,
}

#[derive(Clone, Debug)]
struct StarCount {
    count: u16,
    max: u16,
    transition: Option<StarTransition>,
}

impl StarCount {
    fn start(&mut self, target: u16, duration: f64) {
        let target = target.min(self.max);
        let difference = self.count.abs_diff(target);
        if duration <= 0.0 || difference == 0 {
            self.count = target;
            self.transition = None;
        } else {
            self.transition = Some(StarTransition {
                target,
                step: duration / f64::from(difference),
                elapsed: 0.0,
            });
        }
    }

    fn update(&mut self, delta: f64) {
        let Some(ramp) = &mut self.transition else { return };
        ramp.elapsed += delta;
        let steps = (ramp.elapsed / ramp.step) as u16;
        if steps >= self.count.abs_diff(ramp.target) {
            self.count = ramp.target;
            self.transition = None;
        } else {
            self.count = if ramp.target > self.count {
                self.count + steps
            } else {
                self.count - steps
            };
            ramp.elapsed -= f64::from(steps) * ramp.step;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudLayer {
    pub uv_offset: [f32; 2],
    pub colour: Colour,
    pub texture: u8,
    pub alpha: f32,
    pub incoming: Option<CloudBlend>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudBlend {
    pub texture: u8,
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudChanges {
    #[default]
    ByLayer,
    BySet,
}

#[derive(Clone, Copy, Debug)]
struct CrossFade {
    layer: usize,
    texture: u8,
    fade: Interpolator<f32>,
    next: Option<(u8, f64)>,
}

#[derive(Clone, Debug)]
struct Clouds {
    textures: [u8; 2],
    changes: CloudChanges,
    fade: Option<CrossFade>,
    fade_held: bool,
    offsets: [[f64; 2]; 2],
    elapsed: f64,
}

impl Clouds {
    fn new(textures: [u8; 2], changes: CloudChanges) -> Self {
        Self {
            textures,
            changes,
            fade: None,
            fade_held: false,
            offsets: [[0.0; 2]; 2],
            elapsed: 0.0,
        }
    }

    fn start(&mut self, target: [u8; 2], duration: f64) {
        let running = self.fade.take();
        self.fade_held = false;
        match self.changes {
            CloudChanges::ByLayer => {
                if let Some(fade) = running {
                    if let Some(texture) = self.textures.get_mut(fade.layer) {
                        *texture = fade.texture;
                    }
                    if let Some((texture, _)) = fade.next {
                        self.textures[1] = texture;
                    }
                }
                self.start_by_layer(target, duration);
            }
            CloudChanges::BySet => self.start_by_set(target, duration),
        }
    }

    fn start_by_layer(&mut self, target: [u8; 2], duration: f64) {
        if duration <= 0.0 {
            self.textures = target;
            return;
        }
        let [from1, from2] = self.textures;
        let [to1, to2] = target;
        let half = duration / 2.0;
        match [from1 != to1, from2 != to2] {
            [true, true] => self.start_layer(0, to1, half, Some((to2, half))),
            [true, false] => self.start_layer(0, to1, duration, None),
            [false, true] => self.start_layer(1, to2, duration, None),
            [false, false] => {}
        }
    }

    fn start_by_set(&mut self, target: [u8; 2], duration: f64) {
        let [to1, to2] = target;
        let (kept, incoming) = match target.map(|texture| self.textures.contains(&texture)) {
            [true, true] => return,
            [true, false] => (to1, to2),
            [false, true] => (to2, to1),
            [false, false] => {
                if duration <= 0.0 {
                    self.textures = target;
                } else {
                    let half = duration / 2.0;
                    self.start_layer(1, to1, half, Some((to2, half)));
                }
                return;
            }
        };
        if self.textures[0] != kept {
            self.textures.swap(0, 1);
        }
        if duration <= 0.0 {
            self.textures[1] = incoming;
        } else {
            self.start_layer(1, incoming, duration, None);
        }
    }

    fn start_layer(&mut self, layer: usize, texture: u8, duration: f64, next: Option<(u8, f64)>) {
        let mut fade = Interpolator::new(1.0);
        fade.start(0.0, duration);
        self.fade = Some(CrossFade {
            layer,
            texture,
            fade,
            next,
        });
    }

    fn update(&mut self, delta: f64, sky: &Sky) {
        self.elapsed += delta;
        if self.elapsed >= f64::from(sky.cloud_scroll_step) {
            for (offset, scroll) in self
                .offsets
                .iter_mut()
                .flatten()
                .zip(sky.cloud_scroll.into_iter().flatten())
            {
                *offset += f64::from(scroll) * self.elapsed;
                if *offset > 10.0 {
                    *offset -= 10.0;
                }
            }
            self.elapsed = 0.0;
        }
        if !self.fade_held {
            self.update_fade(delta);
        }
    }

    fn update_fade(&mut self, mut delta: f64) {
        while let Some(fade) = &mut self.fade {
            let overflow = delta - fade.fade.remaining();
            fade.fade.update(delta);
            if fade.fade.value() > 0.0 {
                break;
            }
            if let Some(texture) = self.textures.get_mut(fade.layer) {
                *texture = fade.texture;
            }
            let next = fade.next;
            self.fade = None;
            if let Some((texture, duration)) = next {
                if self.changes == CloudChanges::BySet {
                    self.textures.swap(0, 1);
                    self.offsets.swap(0, 1);
                }
                self.start_layer(1, texture, duration, None);
                delta = overflow.max(0.0);
            }
        }
    }

    fn layers(&self, colours: [Colour; 2]) -> [CloudLayer; 2] {
        let layer = |texture, colour: Colour, offset: [f64; 2]| {
            let [_, _, _, alpha] = colour.0;
            CloudLayer {
                uv_offset: offset.map(|v| v as f32),
                colour,
                texture,
                alpha: f32::from(alpha) / 255.0,
                incoming: None,
            }
        };
        let [texture1, texture2] = self.textures;
        let [colour1, colour2] = colours;
        let [offset1, offset2] = self.offsets;
        let mut layers = [
            layer(texture1, colour1, offset1),
            layer(texture2, colour2, offset2),
        ];
        if let Some(fade) = self.fade
            && let Some(layer) = layers.get_mut(fade.layer)
        {
            layer.alpha = layer.alpha.min(fade.fade.value());
            layer.incoming = Some(CloudBlend {
                texture: fade.texture,
                alpha: 1.0 - layer.alpha,
            });
        }
        layers
    }
}

#[derive(Clone, Debug)]
pub(super) struct Visuals {
    pub sky: Interpolator<Colour>,
    pub fog: Interpolator<Colour>,
    sun_parts: [(Interpolator<Colour>, Interpolator<f32>); 3],
    cloud_colours: [Interpolator<Colour>; 2],
    lights: [(Interpolator<Colour>, Interpolator<Colour>); 3],
    stars: StarCount,
    clouds: Clouds,
    pub moon_phase: u64,
}

impl Visuals {
    pub fn new(initial: Initial, sky: &Sky, changes: CloudChanges) -> Self {
        let sun_parts = [initial.sun_disc, initial.sun_glow, initial.sun_flare];
        let lights = [initial.light_sun, initial.light_support, initial.light_camera];
        Self {
            sky: Interpolator::new(initial.sky_colour),
            fog: Interpolator::new(initial.fog_colour),
            sun_parts: sun_parts.map(|p| (Interpolator::new(p.colour), Interpolator::new(p.size))),
            cloud_colours: [initial.cloud_colour_1, initial.cloud_colour_2].map(Interpolator::new),
            lights: lights.map(|p| (Interpolator::new(p.diffuse), Interpolator::new(p.ambient))),
            stars: StarCount {
                count: initial.stars,
                max: sky.stars_max,
                transition: None,
            },
            clouds: Clouds::new(initial.cloud_textures, changes),
            moon_phase: u64::from(initial.moon_phase),
        }
    }

    pub fn update(&mut self, delta: f64, sky: &Sky) {
        self.sky.update(delta);
        self.fog.update(delta);
        for (colour, size) in &mut self.sun_parts {
            colour.update(delta);
            size.update(delta);
        }
        for colour in &mut self.cloud_colours {
            colour.update(delta);
        }
        for (diffuse, ambient) in &mut self.lights {
            diffuse.update(delta);
            ambient.update(delta);
        }
        self.stars.update(delta);
        self.clouds.update(delta, sky);
    }

    pub fn apply(&mut self, target: Target, duration: f64, elapsed: f64) {
        self.apply_at(target, duration, elapsed, false);
    }

    pub fn apply_at(&mut self, target: Target, duration: f64, elapsed: f64, held: bool) {
        fn start<T: Mix>(ramp: &mut Interpolator<T>, goal: T, duration: f64, elapsed: f64, held: bool) {
            ramp.start(goal, duration);
            if duration > 0.0 {
                ramp.set_progress(elapsed / duration);
            }
            if held {
                *ramp = Interpolator::new(ramp.value());
            }
        }
        fn start_pair<A: Mix, B: Mix>(
            (first, second): &mut (Interpolator<A>, Interpolator<B>),
            a: A,
            b: B,
            duration: f64,
            elapsed: f64,
            held: bool,
        ) {
            start(first, a, duration, elapsed, held);
            start(second, b, duration, elapsed, held);
        }
        let [disc, glow, flare] = &mut self.sun_parts;
        let [cloud1, cloud2] = &mut self.cloud_colours;
        let [sun, support, camera] = &mut self.lights;
        match target {
            Target::Stars { count } if held => {
                self.stars.start(count, duration);
                self.stars.update(elapsed);
                self.stars.transition = None;
            }
            Target::Stars { count } => self.stars.start(count, duration - elapsed),
            Target::MoonPhase => self.moon_phase = self.moon_phase.wrapping_add(1),
            Target::CloudTextures { textures } if held => {
                self.clouds.start(textures, duration);
                self.clouds.update_fade(elapsed);
                self.clouds.fade_held = true;
            }
            Target::CloudTextures { textures } => self.clouds.start(textures, duration - elapsed),
            Target::SkyColour { colour } => start(&mut self.sky, colour, duration, elapsed, held),
            Target::FogColour { colour } => start(&mut self.fog, colour, duration, elapsed, held),
            Target::CloudColour1 { colour } => start(cloud1, colour, duration, elapsed, held),
            Target::CloudColour2 { colour } => start(cloud2, colour, duration, elapsed, held),
            Target::SunDisc { colour, size } => start_pair(disc, colour, size, duration, elapsed, held),
            Target::SunGlow { colour, size } => start_pair(glow, colour, size, duration, elapsed, held),
            Target::SunFlare { colour, size } => start_pair(flare, colour, size, duration, elapsed, held),
            Target::LightSun { colour, ambient } => start_pair(sun, colour, ambient, duration, elapsed, held),
            Target::LightSupport { colour, ambient } => {
                start_pair(support, colour, ambient, duration, elapsed, held);
            }
            Target::LightCamera { colour, ambient } => {
                start_pair(camera, colour, ambient, duration, elapsed, held);
            }
        }
    }

    pub fn parts(&self) -> [SunPart; 3] {
        self.sun_parts.map(|(colour, size)| SunPart {
            colour: colour.value(),
            size: size.value(),
        })
    }

    pub fn light_colours(&self) -> [LightColours; 3] {
        self.lights.map(|(diffuse, ambient)| LightColours {
            diffuse: diffuse.value(),
            ambient: ambient.value(),
        })
    }

    pub fn cloud_colours(&self) -> [Colour; 2] {
        self.cloud_colours.map(|v| v.value())
    }

    pub fn layers(&self) -> [CloudLayer; 2] {
        self.clouds.layers(self.cloud_colours())
    }

    pub fn star_count(&self) -> u16 {
        self.stars.count
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::environment::{Colour, DEFAULT_DAY_LENGTH, Target, parse};

    use super::{CloudChanges, Mix, Visuals};

    const SOURCE: &str = "format = 1
[sky]
sun_disc = 'sky/disc.ktx2'
sun_glow = 'sky/glow.ktx2'
sun_flare = 'sky/flare.ktx2'
moon = 'sky/moon.ktx2'
clouds = ['sky/a.ktx2', 'sky/b.ktx2']
stars_max = 8
[weather]
snow_texture = 'sky/snow.ktx2'
petal_textures = ['sky/petal.ktx2']
[[weather.preset]]
id = 1
role = 'base'
";

    // ENV-021: the sky and fog colours, each sun part's colour and size, both cloud colours and
    // the three lights' diffuse and ambient colours run through interpolators; the star count and
    // the moon phase are discrete.
    #[test]
    fn env_021_listed_values_interpolate_and_star_count_and_moon_phase_are_discrete() {
        let asset = parse("test.csenv", SOURCE.as_bytes(), DEFAULT_DAY_LENGTH).unwrap();
        let initial = asset.initial;
        let mut visuals = Visuals::new(initial, &asset.sky, CloudChanges::ByLayer);
        let colour = Colour([0, 64, 128, 255]);
        let ambient = Colour([16, 32, 48, 255]);
        let size = 1.0;
        assert_eq!(initial.stars, 0);
        for target in [
            Target::SkyColour { colour },
            Target::FogColour { colour },
            Target::SunDisc { colour, size },
            Target::SunGlow { colour, size },
            Target::SunFlare { colour, size },
            Target::CloudColour1 { colour },
            Target::CloudColour2 { colour },
            Target::LightSun { colour, ambient },
            Target::LightSupport { colour, ambient },
            Target::LightCamera { colour, ambient },
            Target::Stars { count: 8 },
            Target::MoonPhase,
        ] {
            visuals.apply(target, 2.0, 0.0);
        }
        assert_eq!(visuals.moon_phase, u64::from(initial.moon_phase) + 1);

        // Halfway through the two seconds every interpolated value is halfway.
        visuals.update(1.0, &asset.sky);
        let half = |from: Colour, to: Colour| from.mix(to, 0.5);
        assert_eq!(visuals.sky.value(), half(initial.sky_colour, colour));
        assert_eq!(visuals.fog.value(), half(initial.fog_colour, colour));
        let starts = [initial.sun_disc, initial.sun_glow, initial.sun_flare];
        for (part, start) in visuals.parts().into_iter().zip(starts) {
            assert_eq!(part.colour, half(start.colour, colour));
            assert_eq!(part.size, start.size.mix(size, 0.5));
            assert_ne!((part.colour, part.size), (colour, size));
        }
        assert_eq!(
            visuals.cloud_colours(),
            [
                half(initial.cloud_colour_1, colour),
                half(initial.cloud_colour_2, colour)
            ]
        );
        let starts = [initial.light_sun, initial.light_support, initial.light_camera];
        for (light, start) in visuals.light_colours().into_iter().zip(starts) {
            assert_eq!(light.diffuse, half(start.diffuse, colour));
            assert_eq!(light.ambient, half(start.ambient, ambient));
        }
        // The star count steps one star every 2 / 8 seconds: four by now.
        assert_eq!(visuals.star_count(), 4);
        assert_eq!(visuals.moon_phase, u64::from(initial.moon_phase) + 1);

        visuals.update(1.0, &asset.sky);
        assert_eq!(visuals.sky.value(), colour);
        assert_eq!(visuals.fog.value(), colour);
        assert!(
            visuals
                .parts()
                .iter()
                .all(|part| (part.colour, part.size) == (colour, size))
        );
        assert_eq!(visuals.cloud_colours(), [colour; 2]);
        assert!(
            visuals
                .light_colours()
                .iter()
                .all(|light| (light.diffuse, light.ambient) == (colour, ambient))
        );
        assert_eq!(visuals.star_count(), 8);
    }
}
