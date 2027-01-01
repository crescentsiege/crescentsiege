//! The developer sight check (`cs-client --sight-check`): SKC-043's line-of-sight test (ZON-049, Q-2646) on a
//! release's zone, without a session, with what blocked the line.
//!
//! The zone is entered as the world enters it ([`WorldScene::enter`]: the same zone asset, collision mesh, placed
//! objects and their shapes, with a headless GPU), and the line is tested by [`test_sight`], the function the skill
//! checks use, against the zone's movement geometry. Only collision blocks: the zone's collision faces, then the
//! part collision of the objects with `part_collision` the caster stands within the radius of. Nothing drawn is
//! tested and no camera is involved, so the answer is the in-game test's for the same line.
//!
//! ```text
//! cs-client --sight-check --content <release manifest or folder> --zone <zone id>
//!     --from x,y,z --to x,y,z [--from-height h] [--to-height h] [--original] [--short m] [--no-objects]
//! ```
//!
//! - `--from`, `--to`: the caster's and the target's feet, in engine coordinates as the client trace prints them
//!   (engine z is the original z negated). With two values (`x,z`) the feet stand on the zone's ground there.
//!   `--original` reads every given z as an original z and negates it.
//! - `--from-height`, `--to-height`: the characters' heights; the line runs between their mid-heights. Default
//!   `character.default_height` (1.8 m), what a character whose look gives no height has; the client trace's
//!   `sight_test` lines print the caster's and the target's heights.
//! - `--short`: the shortening; default `skills.sight_short` (0.2 m).
//! - `--no-objects`: leave the objects out, as a zone of `skills.sight_ignore_zones` does; by default they are left
//!   out exactly when the zone is listed there.

use std::{ffi::OsString, path::PathBuf};

use cs_engine::{
    assets::{Assets, Result, RuntimeProfile},
    front_scene::SelectVideo,
    scene::{WorldEntry, WorldScene, camera::Camera, zones_for_release},
};
use cs_platform::{
    config::{LoadOptions, Program, Registry},
    window::PixelSize,
};
use cs_render::{GpuDevice, RenderSettings};
use cs_world::movement::{MovementWorld, Vec2, Vec3};

use super::content::Content;
use crate::{
    skills::sight::{SightTest, test_sight},
    world::pick::SceneObjects,
};

/// The command's flag.
pub(crate) const FLAG: &str = "--sight-check";

/// A given point: engine coordinates, or `x,z` on the ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Point {
    At(Vec3),
    Ground(Vec2),
}

/// The line to test.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub from: Point,
    pub to: Point,
    pub from_height: Option<f32>,
    pub to_height: Option<f32>,
    pub short: Option<f32>,
    /// `Some(false)` leaves the objects out; `None` follows `skills.sight_ignore_zones`.
    pub objects: Option<bool>,
}

/// The command's arguments.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Options {
    pub content: PathBuf,
    pub zone: u32,
    pub line: Line,
}

impl Options {
    pub(crate) fn parse(args: &[OsString]) -> Result<Self> {
        let mut content = None;
        let mut zone = None;
        let mut from = None;
        let mut to = None;
        let mut from_height = None;
        let mut to_height = None;
        let mut short = None;
        let mut objects = None;
        let mut original = false;
        let mut args = args.iter().map(|arg| arg.to_string_lossy().into_owned());
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
            match arg.as_str() {
                FLAG => {}
                "--content" => content = Some(PathBuf::from(value()?)),
                "--zone" => zone = Some(value()?.parse().map_err(|_| "--zone takes a zone id")?),
                "--from" => from = Some(numbers(&arg, &value()?)?),
                "--to" => to = Some(numbers(&arg, &value()?)?),
                "--from-height" => from_height = Some(number(&arg, &value()?)?),
                "--to-height" => to_height = Some(number(&arg, &value()?)?),
                "--short" => short = Some(number(&arg, &value()?)?),
                "--no-objects" => objects = Some(false),
                "--original" => original = true,
                other => return Err(format!("{FLAG}: unknown argument {other:?}").into()),
            }
        }
        let point = |name: &str, values: Option<Vec<f32>>| -> Result<Point> {
            let values = values.map(|mut values| {
                if original && let Some(z) = values.last_mut() {
                    *z = -*z;
                }
                values
            });
            match values.as_deref() {
                Some(&[x, y, z]) => Ok(Point::At(Vec3::new(x, y, z))),
                Some(&[x, z]) => Ok(Point::Ground(Vec2::new(x, z))),
                Some(_) => Err(format!("{name} takes x,y,z or x,z").into()),
                None => Err(format!("{FLAG} needs {name}").into()),
            }
        };
        Ok(Self {
            content: content.ok_or_else(|| format!("{FLAG} needs --content"))?,
            zone: zone.ok_or_else(|| format!("{FLAG} needs --zone"))?,
            line: Line {
                from: point("--from", from)?,
                to: point("--to", to)?,
                from_height,
                to_height,
                short,
                objects,
            },
        })
    }
}

fn number(flag: &str, text: &str) -> Result<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{flag}: {text:?} is not a number").into())
}

fn numbers(flag: &str, text: &str) -> Result<Vec<f32>> {
    text.split(',').map(|part| number(flag, part)).collect()
}

/// A release's zone, entered as the world enters it, ready to test lines.
pub(crate) struct SightCheck {
    assets: Assets,
    scene: WorldScene,
}

/// A tested line: the test and its report.
#[derive(Debug)]
pub(crate) struct Checked {
    pub test: Option<SightTest>,
    /// The lines the command prints.
    pub report: Vec<String>,
}

impl SightCheck {
    /// Enters zone `zone` of the release at `content`.
    pub(crate) fn open(content: &std::path::Path, zone: u32) -> Result<Self> {
        let content = Content::open(content)?;
        let resolver = content.resolver()?;
        let profile = RuntimeProfile::load(&resolver, &[])?;
        let config = Registry::<Program>::new(cs_render::settings::config_keys())?.load_with_env(
            LoadOptions::default(),
            &std::collections::BTreeMap::new(),
            &[],
        )?;
        let render = RenderSettings::from_config(&config)?;
        let options = render.render_options(profile.render);
        let mut assets = Assets::new(GpuDevice::headless()?, resolver, profile, &render)?;
        let zones =
            zones_for_release(&assets.resolver, &assets.profile)?.ok_or("the release has no zones table")?;
        let mut camera = Camera::default();
        let mut scene = None;
        WorldScene::enter(
            &mut scene,
            &zones,
            zone,
            &mut assets,
            &mut camera,
            WorldEntry {
                options,
                size: PixelSize::new(1024, 768),
                preserve_camera: false,
                capture: None,
                objects: &[],
            },
        )?;
        let mut scene = scene.ok_or_else(|| format!("zone {zone} did not load"))?;
        scene.apply_video(SelectVideo::default());
        Ok(Self { assets, scene })
    }

    /// Tests `line` by SKC-043 and reports it.
    pub(crate) fn check(&self, line: &Line) -> Result<Checked> {
        let profile = &self.assets.profile.profile;
        let defaults = cs_world::looks::LookDimensions::defaults(profile);
        let from_height = line.from_height.unwrap_or(defaults.height);
        let to_height = line.to_height.unwrap_or(defaults.height);
        let short = line
            .short
            .unwrap_or_else(|| profile.float("skills.sight_short").unwrap_or(0.2) as f32);
        let ignored = cs_profile::engine::skills_ui::Options::from_profile(profile)
            .sight_ignore_zones
            .iter()
            .any(|&zone| u32::from(zone) == self.scene.id());
        let objects = line.objects.unwrap_or(!ignored);
        // ZON-049 involves no camera: the geometry's camera point is not used.
        let world = self.scene.movement_geometry(Vec3::ZERO, &[], false);
        let (from, to) = (feet(&world, line.from)?, feet(&world, line.to)?);
        let scene = SceneObjects { scene: &self.scene };
        let origin = from + Vec3::Y * (from_height * 0.5);
        let destination = to + Vec3::Y * (to_height * 0.5);
        let test = test_sight(origin, destination, short, objects, &world);
        let mut report = vec![format!(
            "{FLAG}: zone {} feet {:.2?} (height {from_height:.2}) to {:.2?} (height {to_height:.2}), short {short:.2} \
             m, objects {}",
            self.scene.id(),
            from.to_array(),
            to.to_array(),
            if objects {
                "tested"
            } else if ignored {
                "left out (skills.sight_ignore_zones)"
            } else {
                "left out (--no-objects)"
            }
        )];
        report.push(match &test {
            Some(test) => format!("sight {}", test.describe(&scene)),
            None => format!("sight free: the line is no longer than the shortening ({short:.2} m)"),
        });
        report.push("drawn objects are not tested: only collision blocks a shot (ZON-049, Q-2646)".into());
        Ok(Checked { test, report })
    }
}

/// The feet a given point names: itself, or the zone's ground at `x,z` (ZON-044, from the terrain's height).
fn feet(world: &impl MovementWorld, point: Point) -> Result<Vec3> {
    match point {
        Point::At(position) => Ok(position),
        Point::Ground(xz) => {
            let terrain = world
                .terrain_height(xz)
                .ok_or_else(|| format!("{xz} is outside the zone's terrain"))?;
            let position = Vec3::new(xz.x, terrain, xz.y);
            Ok(position.with_y(world.entity_ground(position).unwrap_or(terrain)))
        }
    }
}

/// Runs the command: opens the zone, tests the line and prints the report, then the verdict alone. Free or blocked
/// both succeed.
pub(crate) fn run(args: &[OsString]) -> Result<()> {
    let options = Options::parse(args)?;
    let check = SightCheck::open(&options.content, options.zone)?;
    let checked = check.check(&options.line)?;
    for line in &checked.report {
        println!("{line}");
    }
    let blocked = checked.test.as_ref().is_some_and(SightTest::blocked);
    println!("{}", if blocked { "blocked" } else { "free" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }

    /// The command reads its points, heights, the objects switch and the original z's sign.
    #[test]
    fn the_sight_check_reads_its_arguments() {
        let options = Options::parse(&args(
            "--sight-check --content rel --zone 21 --from 656.1,4.78,429.2 --to 660,440 --from-height 1.7 \
             --original --no-objects --short 0.3",
        ))
        .unwrap();
        assert_eq!(options.content, PathBuf::from("rel"));
        assert_eq!(options.zone, 21);
        assert_eq!(options.line.from, Point::At(Vec3::new(656.1, 4.78, -429.2)));
        assert_eq!(options.line.to, Point::Ground(Vec2::new(660.0, -440.0)));
        assert_eq!(
            (options.line.from_height, options.line.to_height),
            (Some(1.7), None)
        );
        assert_eq!(
            (options.line.short, options.line.objects),
            (Some(0.3), Some(false))
        );
        for (bad, error) in [
            (
                "--sight-check --zone 1 --from 0,0 --to 1,1",
                "--sight-check needs --content",
            ),
            (
                "--sight-check --content r --zone 1 --from 0,0,0,0 --to 1,1",
                "--from takes x,y,z or x,z",
            ),
            (
                "--sight-check --content r --zone 1 --from 0,x --to 1,1",
                "--from: \"x\" is not a number",
            ),
            (
                "--sight-check --content r --zone 1 --from 0,0 --to 1,1 --eye 0,0,0",
                "--sight-check: unknown argument \"--eye\"",
            ),
        ] {
            assert_eq!(
                Options::parse(&args(bad)).unwrap_err().to_string(),
                error,
                "{bad}"
            );
        }
    }

    /// The synthetic zone (`cs-testdata`, zone 1) entered as the world enters it.
    #[cfg(feature = "gpu")]
    fn synthetic() -> (tempfile::TempDir, SightCheck) {
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate(folder.path()).unwrap();
        let check = SightCheck::open(folder.path(), 1).unwrap();
        (folder, check)
    }

    #[cfg(feature = "gpu")]
    fn line(from: Vec3, to: Vec3) -> Line {
        Line {
            from: Point::At(from),
            to: Point::At(to),
            from_height: Some(1.0),
            to_height: Some(1.0),
            short: None,
            objects: None,
        }
    }

    /// The line between two mid-height points, as the check's feet at 1 m heights.
    #[cfg(feature = "gpu")]
    fn between(from: Vec3, to: Vec3) -> Line {
        line(from - Vec3::Y * 0.5, to - Vec3::Y * 0.5)
    }

    #[cfg(feature = "gpu")]
    impl SightCheck {
        /// Prepares one zone update from a camera at `eye` looking at `look`, as the world's frame would: the objects
        /// that camera draws become the drawn ones.
        fn draw_from(&mut self, eye: Vec3, look: Vec3) {
            let delta = look - eye;
            let direction = delta.normalize();
            let mut camera = Camera {
                mode: cs_engine::scene::camera::CameraMode::FreeFly,
                position: eye,
                target: look,
                yaw: direction.x.atan2(direction.z),
                pitch: direction.y.asin(),
                distance: delta.length(),
                ..Camera::default()
            };
            self.scene
                .settle_zone(
                    PixelSize::new(256, 192),
                    &self.assets,
                    &mut camera,
                    std::time::Duration::ZERO,
                )
                .unwrap();
        }
    }

    /// SKC-043, ZON-049 on a zone: a line across the synthetic zone's wall at x = 30 (a collision face facing −x) is
    /// blocked by that wall face, named as a wall, near x = 30, also with the objects left out (Q-2646); a line across
    /// open ground is free.
    #[cfg(feature = "gpu")]
    #[test]
    fn skc_043_q2646_the_sight_check_names_the_wall_that_blocks_a_line_and_frees_a_clear_one() {
        use cs_world::collision::{Face, SightSource};

        let (_folder, check) = synthetic();
        for objects in [None, Some(false)] {
            let wall = check
                .check(&Line {
                    objects,
                    ..line(Vec3::new(26.0, 0.5, 6.0), Vec3::new(31.5, 0.5, 6.0))
                })
                .unwrap();
            let test = wall.test.as_ref().unwrap();
            assert!(
                matches!(
                    test.hit,
                    Some(crate::skills::sight::SightHit {
                        point,
                        source: Some(SightSource::ZoneFace { flags, .. }),
                        ..
                    }) if (point.x - 30.0).abs() < 1e-3 && flags & Face::WALL != 0
                ),
                "{:?}",
                wall.report
            );
            assert!(wall.report[1].starts_with("sight blocked: "), "{:?}", wall.report);
            assert!(
                wall.report[1].contains("zone collision face #"),
                "{:?}",
                wall.report
            );
            assert!(wall.report[1].contains(" wall)"), "{:?}", wall.report);
        }
        let clear = check
            .check(&line(Vec3::new(4.0, 0.5, 20.0), Vec3::new(10.0, 0.5, 20.0)))
            .unwrap();
        assert!(!clear.test.as_ref().unwrap().blocked(), "{:?}", clear.report);
        assert!(clear.report[1].starts_with("sight free: "), "{:?}", clear.report);
    }

    /// SKC-043, ZON-049 on a zone (Q-2646): a line through the synthetic banner at (12, 0.5, 7) is blocked by the
    /// collision its shape gave the zone, named with the placed object around the point; a line through one of the
    /// banner's drawn triangles that meets no collision is free, and every such line gets the same answer whether the
    /// camera drew the banner or looked away from it.
    #[cfg(feature = "gpu")]
    #[test]
    fn skc_043_q2646_collision_blocks_and_the_drawn_banner_never_does_whatever_the_camera() {
        let (_folder, mut check) = synthetic();
        let index = check
            .scene
            .zone_asset()
            .objects
            .iter()
            .position(|object| object.position[0] == 12.0 && object.position[2] == 7.0)
            .unwrap();
        let banner = check
            .check(&line(Vec3::new(12.0, 0.4, 10.0), Vec3::new(12.0, 0.4, 4.0)))
            .unwrap();
        let point = banner.test.as_ref().unwrap().hit.as_ref().map(|hit| hit.point);
        assert!(
            point.is_some_and(|point| point.distance(Vec3::new(12.0, 0.9, 7.0)) < 1.0),
            "{:?}",
            banner.report
        );
        assert!(
            banner.report[1].contains(&format!(
                "placed object #{index} shape \"meshes/shape_banner.glb\""
            )),
            "{:?}",
            banner.report
        );

        // Lines through the banner's drawn triangles, as the camera facing it draws them, both ways along each
        // triangle's normal.
        check.draw_from(Vec3::new(12.0, 3.0, 14.0), Vec3::new(12.0, 1.0, 7.0));
        assert!(check.scene.zone_objects().drawable_indices().contains(&index));
        let mut triangles = Vec::new();
        check
            .scene
            .zone_objects()
            .for_each_object_triangle(index, |vertices, _| triangles.push(vertices));
        let lines: Vec<_> = triangles
            .iter()
            .filter_map(|&[a, b, c]| {
                let normal = (b - a).cross(c - a).try_normalize()?;
                let centre = (a + b + c) / 3.0;
                Some([
                    (centre + normal, centre - normal),
                    (centre - normal, centre + normal),
                ])
            })
            .flatten()
            .collect();
        let drawn: Vec<_> = lines
            .iter()
            .map(|&(from, to)| check.check(&between(from, to)).unwrap())
            .collect();
        let free = drawn
            .iter()
            .filter(|checked| !checked.test.as_ref().unwrap().blocked())
            .count();
        assert!(free > 0, "no line through a drawn triangle met no collision");

        // The same lines with the camera turned away: the same answers.
        check.draw_from(Vec3::new(12.0, 3.0, 14.0), Vec3::new(12.0, 1.0, 30.0));
        assert!(!check.scene.zone_objects().drawable_indices().contains(&index));
        for (&(from, to), before) in lines.iter().zip(&drawn) {
            let after = check.check(&between(from, to)).unwrap();
            assert_eq!(after.report, before.report, "{from} to {to}");
        }
    }
}
