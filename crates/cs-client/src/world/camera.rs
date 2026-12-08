//! Gameplay camera state in spec pitch coordinates (positive tilts down).

use std::f32::consts::PI;

use cs_engine::{
    clock::FrameTime,
    scene::camera::{Camera, CameraMode},
};
use cs_platform::window::PixelSize;
use cs_profile::{Profile, ProfileValue};
use cs_world::movement::{MovementWorld, Vec3, angle_delta};

use crate::input::{routing::RoutedInput, time::InputStep};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Behind,
    FirstPerson,
    Front,
    #[default]
    Orbit,
}

impl View {
    const ALL: [Self; 4] = [Self::Behind, Self::FirstPerson, Self::Front, Self::Orbit];

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Behind => "behind",
            Self::FirstPerson => "first_person",
            Self::Front => "front",
            Self::Orbit => "orbit",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Factors {
    pub movement: f32,
    pub turn: f32,
    pub zoom: f32,
}

impl Default for Factors {
    fn default() -> Self {
        Self {
            movement: 1.0,
            turn: 1.0,
            zoom: 1.0,
        }
    }
}

#[derive(Debug)]
pub struct FollowCamera {
    view: View,
    pub(crate) adjustments: Adjustments,
    half_turn: f32,
    form_max: f32,
    ending_form: bool,
    factors: Factors,
    free: bool,
}

/// Camera controls retained for the lifetime of the client process.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Adjustments {
    pitches: [f32; 4],
    orbit_yaw: f32,
    orbit_distance: f32,
    zoom: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Anchor {
    pub position: Vec3,
    pub heading: f32,
    pub height: f32,
    pub sitting_root_y: Option<f32>,
}

impl FollowCamera {
    pub fn new(profile: &Profile, saved_view: Option<&str>) -> Self {
        let views = views(profile, "camera.views", &View::ALL);
        let start = saved_view
            .and_then(View::parse)
            .filter(|view| views.contains(view))
            .or_else(|| {
                profile
                    .str("camera.start_view")
                    .and_then(View::parse)
                    .filter(|view| views.contains(view))
            })
            .or_else(|| views.first().copied())
            .unwrap_or_default();
        let orbit_pitch = value(profile, "camera.orbit.pitch_start", 0.4363).clamp(
            value(profile, "camera.orbit.pitch_min", 0.1745),
            value(profile, "camera.orbit.pitch_max", 1.2217),
        );
        let pitch = 0.0_f32.clamp(
            value(profile, "camera.pitch_min", -0.8727),
            value(profile, "camera.pitch_max", 1.2217),
        );
        Self {
            view: start,
            adjustments: Adjustments {
                pitches: [pitch, pitch, pitch, orbit_pitch],
                orbit_yaw: value(profile, "camera.orbit.start_yaw", 0.0),
                orbit_distance: value(profile, "camera.orbit.distance_start", 7.0),
                zoom: 1.0_f32.clamp(
                    value(profile, "camera.zoom_min", 0.4),
                    value(profile, "camera.zoom_max", 1.6),
                ),
            },
            half_turn: 0.0,
            form_max: 0.0,
            ending_form: false,
            factors: Factors::default(),
            free: false,
        }
    }

    #[cfg(feature = "dev")]
    pub(crate) fn set_replay_orbit(&mut self, yaw: f32, pitch: f32, distance: f32) {
        self.view = View::Orbit;
        self.adjustments.orbit_yaw = yaw;
        let [.., orbit_pitch] = &mut self.adjustments.pitches;
        *orbit_pitch = pitch;
        self.adjustments.orbit_distance = distance;
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn click_to_move(&self, profile: &Profile) -> bool {
        views(profile, "camera.click_to_move", &[View::Orbit]).contains(&self.view)
    }

    pub fn next_view(&mut self, profile: &Profile) {
        let views = views(profile, "camera.views", &View::ALL);
        if let Some(index) = views.iter().position(|&view| view == self.view)
            && let Some(next) = views.get(index + 1).or_else(|| views.first())
        {
            self.view = *next;
        }
    }

    pub fn set_free(&mut self, enabled: bool, gm: bool) {
        self.free = enabled && gm;
    }

    pub fn is_free(&self) -> bool {
        self.free
    }

    pub fn set_factors(&mut self, factors: Factors, gm: bool) {
        if gm && factors.movement.is_finite() && factors.turn.is_finite() && factors.zoom.is_finite() {
            self.factors = factors;
        }
    }

    pub fn factors(&self) -> Factors {
        self.factors
    }

    pub fn draw_player(&self, profile: &Profile) -> bool {
        !self.free
            && (self.view != View::FirstPerson
                || profile.bool("camera.first_person.draw_self").unwrap_or(true))
    }

    pub(crate) fn restore_view(&mut self, profile: &Profile, saved: Option<&str>) {
        if let Some(view) = saved.and_then(View::parse)
            && views(profile, "camera.views", &View::ALL).contains(&view)
        {
            self.view = view;
        }
    }

    /// Updates the persistent camera variables and returns mouse-controlled player yaw.
    #[allow(clippy::approx_constant, reason = "use the decimal profile defaults")]
    pub fn input(
        &mut self,
        profile: &Profile,
        input: &RoutedInput,
        size: PixelSize,
        frame: FrameTime,
        alive: bool,
        stunned: bool,
    ) -> f32 {
        if !input.world_handlers && !input.camera_during_block {
            return 0.0;
        }
        let step = InputStep::new(profile, frame);
        let action = |name: &str| input.world_handlers && input.actions.iter().any(|action| action == name);
        if self.free {
            let rates = profile.list("controls.free_rates").unwrap_or_default();
            let rate = |index, default| match rates.get(index) {
                Some(ProfileValue::Float(value)) => *value as f32,
                _ => default,
            };
            for (name, factor, floor, rate) in [
                ("free_move", &mut self.factors.movement, 0.5, rate(0, 30.0)),
                ("free_turn", &mut self.factors.turn, 0.2, rate(1, 6.0)),
                ("free_zoom", &mut self.factors.zoom, 0.5, rate(2, 30.0)),
            ] {
                if action(&format!("{name}_reset")) {
                    *factor = 1.0;
                } else {
                    let difference = i8::from(action(&format!("{name}_up")))
                        - i8::from(*factor > floor && action(&format!("{name}_down")));
                    *factor += f32::from(difference) * step.free_camera_key(rate);
                }
            }
        }

        let orbit = self.view == View::Orbit;
        let mouse = &input.mouse;
        let mut yaw = 0.0;
        let mut pitch = 0.0;
        let mut zoom = step.wheel(value(profile, "camera.wheel_step", 0.1), mouse.wheel[1]);
        if input.world_handlers && mouse.right.held {
            let gain = value(profile, "controls.mouse_gain", 0.0010472);
            let [dx, dy] = mouse.drag_delta.map(|delta| step.mouse(gain, delta as f32));
            if orbit {
                zoom -= dy;
            } else {
                pitch += dy * self.free_factor(self.factors.zoom);
            }
            if alive && (orbit || !stunned) {
                yaw -= dx * self.free_factor(self.factors.turn);
            }
        }
        zoom *= self.free_factor(self.factors.zoom);
        if self.free {
            zoom += axis(action("free_zoom_in"), action("free_zoom_out"))
                * step.per_second(0.5 * self.factors.zoom);
        }
        if let Some(cursor) = mouse
            .cursor
            .filter(|_| input.world_handlers && mouse.turn_at_edge && !size.is_empty())
        {
            let edge = profile.int("controls.edge_px").unwrap_or(1) as f64;
            if orbit || alive && !stunned || !profile.bool("controls.edge_turn_alive").unwrap_or(true) {
                yaw += axis(cursor.x < edge, cursor.x >= f64::from(size.width) - edge)
                    * step.per_second(value(profile, "controls.edge_turn_rate", 2.0));
            }
            if !orbit {
                pitch += axis(cursor.y >= f64::from(size.height) - edge, cursor.y < edge)
                    * step.per_second(value(profile, "controls.edge_pitch_rate", 1.0));
            }
        }
        if input.world_handlers && alive && (orbit || !stunned) && mouse.middle.release {
            self.half_turn = PI;
        }
        if !alive {
            self.half_turn = 0.0;
        } else if !mouse.pause_half_turn && (orbit || !stunned) {
            let turn = step
                .per_second(value(profile, "controls.half_turn_rate", 6.2832))
                .min(self.half_turn);
            self.half_turn -= turn;
            yaw -= turn;
        }
        if orbit {
            pitch += axis(action("pitch_down"), action("pitch_up"))
                * step.per_second(value(profile, "camera.orbit.key_pitch_rate", 0.7854));
            self.adjustments.orbit_yaw = angle_delta(self.adjustments.orbit_yaw + yaw, 0.0);
            yaw = 0.0;
        }
        let (low, high) = if orbit {
            ("camera.orbit.pitch_min", "camera.orbit.pitch_max")
        } else {
            ("camera.pitch_min", "camera.pitch_max")
        };
        if let Some(current) = self.adjustments.pitches.get_mut(self.view as usize) {
            *current = (*current + pitch).clamp(
                value(profile, low, if orbit { 0.1745 } else { -0.8727 }),
                value(profile, high, 1.2217),
            );
        }
        self.zoom(profile, zoom);
        yaw
    }

    pub fn update_form(&mut self, profile: &Profile, camera_max: f32, dt: f32) {
        if self.form_max > value(profile, "camera.orbit.distance_max", 10.0)
            && camera_max == 0.0
            && self.view == View::Orbit
        {
            self.ending_form = true;
        }
        if self.view != View::Orbit || camera_max > 0.0 {
            self.ending_form = false;
        }
        self.form_max = camera_max;
        if self.ending_form {
            let min = value(profile, "camera.orbit.distance_min", 2.0);
            let below = value(profile, "camera.orbit.form_end_below", 10.0);
            if self.adjustments.orbit_distance >= below {
                self.adjustments.orbit_distance -= value(profile, "camera.orbit.form_end_rate", 14.0) * dt;
                if self.adjustments.orbit_distance < min {
                    self.adjustments.orbit_distance = min;
                    self.ending_form = false;
                    return;
                }
            }
            if self.adjustments.orbit_distance < below {
                self.adjustments.orbit_distance = value(profile, "camera.orbit.form_end_rest", 9.0).max(min);
                self.ending_form = false;
            }
        } else if self.view == View::Orbit {
            self.zoom(profile, 0.0);
        }
    }

    pub fn build(&self, world: &impl MovementWorld, profile: &Profile, anchor: Anchor, camera: &mut Camera) {
        self.build_view(profile, anchor, camera);
        self.constrain(world, camera);
    }

    pub(crate) fn build_view(&self, profile: &Profile, anchor: Anchor, camera: &mut Camera) {
        let Anchor {
            mut position,
            heading,
            height,
            sitting_root_y,
        } = anchor;
        if let Some(root_y) = sitting_root_y {
            position.y += root_y - height * 0.5;
        }
        camera.player_anchor = Some(position);
        let lens = cs_render::shading::CameraSettings::from_profile(profile);
        camera.fov_y_deg = lens.fov_y.to_degrees();
        camera.near = lens.near;
        camera.mode = CameraMode::FreeFly;
        camera.yaw = match self.view {
            View::Orbit => self.adjustments.orbit_yaw,
            View::Front => heading + PI,
            _ => heading,
        };
        camera.pitch = -self
            .adjustments
            .pitches
            .get(self.view as usize)
            .copied()
            .unwrap_or_default();
        let direction = camera.forward();
        if self.view == View::FirstPerson {
            camera.position = position + Vec3::Y * (height - value(profile, "camera.first_person.drop", 0.1));
            camera.distance = 1.0;
            camera.target = camera.position + direction;
            return;
        }

        let target = position + Vec3::Y * value(profile, "camera.look_height", 0.8) * height;
        let distance = match self.view {
            View::Orbit => self.adjustments.orbit_distance,
            View::Behind => {
                value(profile, "camera.behind.distance", 2.0) * height * self.adjustments.zoom / lens.fov_y
            }
            View::Front => value(profile, "camera.front.distance", 2.0) * height * self.adjustments.zoom,
            View::FirstPerson => 0.0,
        };
        camera.position = target - direction * distance;
        camera.target = target;
        camera.distance = if distance > 0.0 { distance } else { 1.0 };
    }

    pub(crate) fn constrain(&self, world: &impl MovementWorld, camera: &mut Camera) {
        if self.free || self.view == View::FirstPerson {
            return;
        }
        camera.position = world.camera_eye(camera.target, camera.position, camera.near);
        let offset = camera.target - camera.position;
        camera.distance = offset.length();
        if camera.distance > 0.0 {
            let horizontal = offset.x.hypot(offset.z);
            if horizontal > 0.000_001 {
                camera.yaw = offset.x.atan2(offset.z);
            }
            camera.pitch = offset.y.atan2(horizontal).clamp(
                -cs_engine::scene::camera::MAX_PITCH,
                cs_engine::scene::camera::MAX_PITCH,
            );
        } else {
            camera.distance = 1.0;
        }
    }

    fn free_factor(&self, factor: f32) -> f32 {
        if self.free && factor > 0.0 { factor } else { 1.0 }
    }

    fn zoom(&mut self, profile: &Profile, amount: f32) {
        let free_max = self.free.then(|| value(profile, "camera.free.max", 200.0));
        match self.view {
            View::Behind | View::Front => {
                let min = value(profile, "camera.zoom_min", 0.4);
                let max = free_max
                    .unwrap_or_else(|| value(profile, "camera.zoom_max", 1.6))
                    .max(min);
                self.adjustments.zoom = (self.adjustments.zoom - amount).clamp(min, max);
            }
            View::Orbit if !self.ending_form => {
                let min = value(profile, "camera.orbit.distance_min", 2.0);
                let max = free_max
                    .or((self.form_max > 0.0).then_some(self.form_max))
                    .unwrap_or_else(|| value(profile, "camera.orbit.distance_max", 10.0))
                    .max(min);
                self.adjustments.orbit_distance = (self.adjustments.orbit_distance
                    - value(profile, "camera.orbit.zoom_metres", 4.0) * amount)
                    .clamp(min, max);
            }
            _ => {}
        }
    }
}

fn value(profile: &Profile, key: &str, default: f64) -> f32 {
    profile.float(key).unwrap_or(default) as f32
}

fn views(profile: &Profile, key: &str, defaults: &[View]) -> Vec<View> {
    profile.list(key).map_or_else(
        || defaults.to_vec(),
        |list| {
            list.iter()
                .filter_map(|name| match name {
                    ProfileValue::Str(name) => View::parse(name),
                    _ => None,
                })
                .collect()
        },
    )
}

fn axis(positive: bool, negative: bool) -> f32 {
    f32::from(i8::from(positive) - i8::from(negative))
}
