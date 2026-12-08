#![allow(clippy::unwrap_used)]

use cs_formats::mesh::{Address, AlphaTest, Comparison, Filter, MipFilter};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_render::material::{Material, MaterialDefaults, defaults_from_profile};
use cs_render::passes::{PassSettings, ScenePass};
use cs_render::shading::{CameraSettings, Light, LightKind, LightingSettings, Vec3, VisibilitySettings};

fn schema() -> ProfileSchema {
    ProfileSchema::from_registrars(&[
        cs_render::settings::register_profile,
        cs_render::shading::register_profile,
    ])
    .unwrap()
}

fn profile(render: &str) -> Profile {
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            r#"
            name = "shading-test"
            version = "0.1.0"
            profile_api = "1.0"
            [parts]
            values = ["render", "effects", "camera", "view", "cull"]
        "#,
        )
        .with("profile/render.toml", render)
        .with("profile/effects.toml", "shared_transparent_pass = true")
        .with("profile/camera.toml", "fov = 1.0\nnear = 1.5")
        .with("profile/view.toml", "distance_max = 80")
        .with(
            "profile/cull.toml",
            "shape_far_factor = 4\nshape_sphere_scale = 'y'",
        );
    Profile::load(&source, &schema(), &EngineTables::new()).unwrap()
}

// MESH-023, REN-020/021 and REN-030/032 profile inputs.
#[test]
fn classic_profile_defaults_and_overrides() {
    let neutral = Profile::defaults(&schema(), &EngineTables::new());
    assert_eq!(
        defaults_from_profile(&neutral).unwrap(),
        MaterialDefaults::default()
    );
    assert_eq!(
        LightingSettings::from_profile(&neutral),
        LightingSettings::default()
    );
    assert_eq!(CameraSettings::from_profile(&neutral), CameraSettings::default());
    assert_eq!(
        VisibilitySettings::from_profile(&neutral),
        VisibilitySettings::default()
    );

    let profile = profile(
        r#"
        alpha_test = "greater 0.25"
        normalize_normals = false
        light_limit = 2
        filter = "point"
        mip_filter = "none"
        lod_bias = -1
        address = "mirror"
        pass_order = ["weather", "transparent", "water", "effects", "opaque"]
    "#,
    );
    let defaults = defaults_from_profile(&profile).unwrap();
    assert_eq!(
        defaults,
        MaterialDefaults {
            alpha_test: AlphaTest::Compare(Comparison::Greater, 0.25),
            filter: Filter::Point,
            mip_filter: MipFilter::None,
            lod_bias: -1.0,
            address: Address::Mirror,
        }
    );
    let mut material = Material::default();
    assert_eq!(material.alpha_test_or(&defaults), defaults.alpha_test);
    material.alpha_test = Some(AlphaTest::Disabled);
    material.lod_bias = Some(0.0);
    assert_eq!(material.alpha_test_or(&defaults), AlphaTest::Disabled);
    assert_eq!(material.sampling(&defaults).lod_bias, 0.0);

    let lighting = LightingSettings::from_profile(&profile);
    assert!(!lighting.normalize_normals);
    let light = Light {
        kind: LightKind::Directional {
            direction: Vec3::NEG_Z,
        },
        diffuse: [1.0; 3],
        specular: [0.0; 3],
        ambient: [0.0; 3],
    };
    assert_eq!(lighting.active_lights(&[light; 10]).len(), 2);
    assert_eq!(LightingSettings::default().active_lights(&[light; 10]).len(), 8);

    let settings = PassSettings::from_profile(&profile).unwrap();
    assert!(settings.shared_transparent_effects);
    assert_eq!(
        settings.order().collect::<Vec<_>>(),
        [
            ScenePass::Sky,
            ScenePass::Terrain,
            ScenePass::Weather,
            ScenePass::Transparent,
            ScenePass::Water,
            ScenePass::Effects,
            ScenePass::Shapes,
            ScenePass::Characters,
            ScenePass::WorldUi,
            ScenePass::ScreenUi,
        ]
    );
    let projection = CameraSettings::from_profile(&profile);
    assert_eq!(
        projection,
        CameraSettings {
            fov_y: 1.0,
            near: 1.5,
            far: 80.0
        }
    );
    let camera = projection
        .camera(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.0, Some(40.0))
        .unwrap();
    assert_eq!(camera.far, 40.0);
    assert!(camera.sphere_visible(Vec3::new(0.0, 0.0, -3.0), 0.5));
    assert!(!camera.sphere_visible(Vec3::new(0.0, 0.0, -0.5), 0.1));
    let cull = VisibilitySettings::from_profile(&profile);
    assert_eq!(cull.shape_sphere_scale, cs_formats::shape::ShapeSphereScale::Y);
    let edge = Vec3::new(0.0, 0.0, -43.0);
    assert!(cull.shape_visible(camera, edge, edge, 1.0, 1.0, true));
    assert!(!cull.shape_visible(camera, edge, edge, 1.0, 1.0, false));
    assert!(!cull.shape_visible(camera, edge * 2.0, edge * 2.0, 1.0, 1.0, true));
    assert!(!cull.character_visible(camera, edge, 1.0));
}

#[test]
fn invalid_alpha_test_and_pass_order_return_errors() {
    let profile = profile(
        r#"
        alpha_test = "less 1.1"
        pass_order = ["opaque", "water", "transparent", "effects", "effects"]
    "#,
    );
    assert!(defaults_from_profile(&profile).is_err());
    assert!(PassSettings::from_profile(&profile).is_err());
}
