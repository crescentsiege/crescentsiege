//! `CS_material` (MESH-020 to MESH-023): every field, the defaults, each invalid value refused with a
//! message naming the field, round trips through the writer, the pass rule, profile defaults and
//! frame-texture timing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::gltf::json::{self, Value};
use cs_formats::mesh::{
    Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Comparison, Filter, FrameClock, Material,
    MaterialDefaults, MipFilter, Pass, Sampling, SecondStage, SortGroup, Texture2Mode, Texture2Uv,
    TextureSource,
};

fn parse(text: &str) -> Result<Material, String> {
    Material::from_json(&json::parse(text.as_bytes()).unwrap()).map_err(|e| e.to_string())
}

#[test]
fn defaults() {
    let m = parse("{}").unwrap();
    assert_eq!(m, Material::default());
    assert_eq!(m.diffuse, [1.0; 4]);
    assert_eq!(m.ambient, [1.0; 4]);
    assert_eq!(m.specular, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(m.emissive, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(m.specular_power, 0.0);
    assert!(m.lit && m.depth_test && m.depth_write && m.fog && !m.two_sided);
    assert_eq!(m.texture, TextureSource::None);
    assert_eq!(m.texture2, None);
    assert_eq!(m.colour_op, ColourOp::Modulate);
    assert_eq!(m.alpha_source, AlphaSource::Texture);
    assert_eq!(m.blend, Blend::Opaque);
    assert_eq!(m.alpha_test, None);
    assert_eq!(
        (m.filter, m.mip_filter, m.lod_bias, m.address),
        (None, None, None, None)
    );
    assert_eq!(m.sort_group, SortGroup::Normal);
    assert_eq!(m.pass(), Pass::Opaque);
    assert_eq!(json::write(&m.to_json()).unwrap(), "{}");
}

#[test]
fn every_field() {
    let m = parse(
        r#"{
        "diffuse": [0.5, 0.25, 1, 0.75], "ambient": [0, 0, 0, 0], "specular": [1, 1, 1, 1],
        "emissive": [0.1, 0.2, 0.3, 0.4], "specular_power": 12.5, "lit": false,
        "texture_frames": ["fx/fire/0.ktx2", "", "fx/fire/2.ktx2"], "texture_fps": 24,
        "texture2": "fx/env.ktx2", "texture2_mode": "blend_by_alpha", "texture2_uv": "reflection",
        "colour_op": "texture", "alpha_source": "vertex_x_texture",
        "blend": {"src": "src_alpha", "dst": "inv_src_alpha"}, "alpha_test": "greater_equal 0.5",
        "depth_test": false, "depth_write": false, "two_sided": true, "fog": false,
        "filter": "point", "mip_filter": "none", "lod_bias": -1, "address": "mirror", "sort_group": "first",
        "extras": {"note": "ignored"}
    }"#,
    )
    .unwrap();
    assert_eq!(m.diffuse, [0.5, 0.25, 1.0, 0.75]);
    assert_eq!(m.ambient, [0.0; 4]);
    assert_eq!(m.specular, [1.0; 4]);
    assert_eq!(m.emissive, [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(m.specular_power, 12.5);
    assert!(!m.lit);
    assert_eq!(
        m.texture,
        TextureSource::Frames {
            fps: 24.0,
            frames: vec![Some("fx/fire/0.ktx2".into()), None, Some("fx/fire/2.ktx2".into())],
        }
    );
    assert_eq!(
        m.texture2,
        Some(SecondStage {
            texture: "fx/env.ktx2".into(),
            mode: Texture2Mode::BlendByAlpha,
            uv: Texture2Uv::Reflection,
        })
    );
    assert_eq!(m.colour_op, ColourOp::Texture);
    assert_eq!(m.alpha_source, AlphaSource::VertexTimesTexture);
    assert_eq!(
        m.blend,
        Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha
        }
    );
    assert_eq!(
        m.alpha_test,
        Some(AlphaTest::Compare(Comparison::GreaterEqual, 0.5))
    );
    assert!(!m.depth_test && !m.depth_write && m.two_sided && !m.fog);
    assert_eq!(m.filter, Some(Filter::Point));
    assert_eq!(m.mip_filter, Some(MipFilter::None));
    assert_eq!(m.lod_bias, Some(-1.0));
    assert_eq!(m.address, Some(Address::Mirror));
    assert_eq!(m.sort_group, SortGroup::First);
    assert_eq!(m.pass(), Pass::Transparent);
    // Round trip through the writer, and the writer is deterministic.
    let v = m.to_json();
    assert_eq!(Material::from_json(&v).unwrap(), m);
    assert_eq!(
        json::write(&v).unwrap(),
        json::write(&Material::from_json(&v).unwrap().to_json()).unwrap()
    );
}

#[test]
fn single_texture_and_stage_defaults() {
    let m = parse(r#"{"texture": "items/sword.ktx2", "texture2": "fx/glow.ktx2", "alpha_test": "none"}"#)
        .unwrap();
    assert_eq!(m.texture, TextureSource::Single("items/sword.ktx2".into()));
    let s = m.texture2.clone().unwrap();
    assert_eq!((s.mode, s.uv), (Texture2Mode::Modulate, Texture2Uv::Uv0));
    assert_eq!(m.alpha_test, Some(AlphaTest::Disabled));
    let frames = parse(r#"{"texture_frames": ["a.ktx2"]}"#).unwrap();
    assert_eq!(
        frames.texture,
        TextureSource::Frames {
            fps: 10.0,
            frames: vec![Some("a.ktx2".into())]
        }
    );
    for t in [&m, &frames] {
        assert_eq!(&Material::from_json(&t.to_json()).unwrap(), t);
    }
}

#[test]
fn every_enum_value_round_trips() {
    for f in BlendFactor::ALL {
        let m = parse(&format!(
            r#"{{"blend": {{"src": "{0}", "dst": "{0}"}}}}"#,
            f.as_str()
        ))
        .unwrap();
        assert_eq!(m.blend, Blend::Factors { src: *f, dst: *f });
    }
    for c in Comparison::ALL {
        let m = parse(&format!(r#"{{"alpha_test": "{} 0.25"}}"#, c.as_str())).unwrap();
        assert_eq!(m.alpha_test, Some(AlphaTest::Compare(*c, 0.25)));
        assert_eq!(Material::from_json(&m.to_json()).unwrap(), m);
    }
    for (key, names) in [
        (
            "colour_op",
            ColourOp::ALL.iter().map(|x| x.as_str()).collect::<Vec<_>>(),
        ),
        (
            "alpha_source",
            AlphaSource::ALL.iter().map(|x| x.as_str()).collect(),
        ),
        ("filter", Filter::ALL.iter().map(|x| x.as_str()).collect()),
        ("mip_filter", MipFilter::ALL.iter().map(|x| x.as_str()).collect()),
        ("address", Address::ALL.iter().map(|x| x.as_str()).collect()),
        ("sort_group", SortGroup::ALL.iter().map(|x| x.as_str()).collect()),
    ] {
        for n in names {
            let m = parse(&format!(r#"{{"{key}": "{n}"}}"#)).unwrap();
            assert_eq!(Material::from_json(&m.to_json()).unwrap(), m, "{key} {n}");
        }
    }
    for mode in Texture2Mode::ALL {
        for uv in Texture2Uv::ALL {
            let m = parse(&format!(
                r#"{{"texture2": "t.ktx2", "texture2_mode": "{}", "texture2_uv": "{}"}}"#,
                mode.as_str(),
                uv.as_str()
            ))
            .unwrap();
            assert_eq!(Material::from_json(&m.to_json()).unwrap(), m);
        }
    }
}

#[test]
fn each_invalid_value_is_refused_with_a_message() {
    let cases = [
        (r#"[]"#, "CS_material: must be a JSON object"),
        (r#"{"shininess": 1}"#, "CS_material.shininess: unknown field"),
        (
            r#"{"diffuse": [1, 1, 1]}"#,
            "CS_material.diffuse: must be an array of 4 numbers (RGBA)",
        ),
        (
            r#"{"ambient": [1, 1, 1, 1.5]}"#,
            "CS_material.ambient: component 1.5 is outside 0..1",
        ),
        (
            r#"{"specular": "white"}"#,
            "CS_material.specular: must be an array of 4 numbers (RGBA)",
        ),
        (
            r#"{"emissive": [0, 0, -0.1, 0]}"#,
            "CS_material.emissive: component -0.1 is outside 0..1",
        ),
        (
            r#"{"specular_power": -1}"#,
            "CS_material.specular_power: must not be negative",
        ),
        (
            r#"{"specular_power": 1e300}"#,
            "CS_material.specular_power: must be a finite 32-bit number",
        ),
        (r#"{"lit": 1}"#, "CS_material.lit: must be true or false"),
        (
            r#"{"texture": "Textures/A.ktx2"}"#,
            "CS_material.texture: `Textures/A.ktx2` is not a valid asset ID (PKG-010)",
        ),
        (
            r#"{"texture": 5}"#,
            "CS_material.texture: must be an asset ID string",
        ),
        (
            r#"{"texture": "a", "texture_frames": ["b"]}"#,
            "CS_material.texture_frames: cannot be combined with `texture`",
        ),
        (
            r#"{"texture_fps": 5}"#,
            "CS_material.texture_fps: applies only with `texture_frames`",
        ),
        (
            r#"{"texture_frames": []}"#,
            "CS_material.texture_frames: must hold 1 to 1024 entries",
        ),
        (
            r#"{"texture_frames": "a"}"#,
            "CS_material.texture_frames: must be an array of asset IDs or empty strings",
        ),
        (
            r#"{"texture_frames": ["a", "../b"]}"#,
            "CS_material.texture_frames[1]: `../b` is not a valid asset ID (PKG-010)",
        ),
        (
            r#"{"texture_frames": ["a"], "texture_fps": -2}"#,
            "CS_material.texture_fps: must not be negative",
        ),
        (
            r#"{"texture2": ""}"#,
            "CS_material.texture2: `` is not a valid asset ID (PKG-010)",
        ),
        (
            r#"{"texture2_mode": "add"}"#,
            "CS_material.texture2_mode: applies only with `texture2`",
        ),
        (
            r#"{"texture2_uv": "uv1"}"#,
            "CS_material.texture2_uv: applies only with `texture2`",
        ),
        (
            r#"{"texture2": "t", "texture2_mode": "subtract"}"#,
            "CS_material.texture2_mode: `subtract` is not one of: modulate, modulate2x, add, blend_by_alpha",
        ),
        (
            r#"{"texture2": "t", "texture2_uv": "uv2"}"#,
            "CS_material.texture2_uv: `uv2` is not one of: uv0, uv1, reflection",
        ),
        (
            r#"{"colour_op": "replace"}"#,
            "CS_material.colour_op: `replace` is not one of: modulate, modulate2x, add, add_signed, modulate_add, texture, texture_squared, diffuse",
        ),
        (
            r#"{"alpha_source": 0}"#,
            "CS_material.alpha_source: must be one of: texture, vertex, vertex_x_texture",
        ),
        (
            r#"{"blend": "additive"}"#,
            "CS_material.blend: must be \"opaque\" or an object with `src` and `dst`",
        ),
        (
            r#"{"blend": {"src": "one"}}"#,
            "CS_material.blend.dst: is required",
        ),
        (
            r#"{"blend": {"src": "one", "dst": "two"}}"#,
            "CS_material.blend.dst: `two` is not one of: zero, one, src_colour, inv_src_colour, src_alpha, inv_src_alpha, dst_colour, inv_dst_colour, dst_alpha, inv_dst_alpha",
        ),
        (
            r#"{"blend": {"src": "one", "dst": "one", "op": "add"}}"#,
            "CS_material.blend: unknown key `op` (only `src` and `dst`)",
        ),
        (
            r#"{"alpha_test": "greater"}"#,
            "CS_material.alpha_test: `greater` is not \"none\" or \"<comparison> <reference>\"",
        ),
        (
            r#"{"alpha_test": "bigger 0"}"#,
            "CS_material.alpha_test: `bigger` is not one of: never, less, equal, less_equal, greater, not_equal, greater_equal, always",
        ),
        (
            r#"{"alpha_test": "greater 2"}"#,
            "CS_material.alpha_test: reference 2 is outside 0..1",
        ),
        (
            r#"{"alpha_test": "greater x"}"#,
            "CS_material.alpha_test: reference `x` is not a decimal number",
        ),
        (
            r#"{"alpha_test": "greater -0"}"#,
            "CS_material.alpha_test: reference `-0` is not a decimal number",
        ),
        (
            r#"{"alpha_test": 0}"#,
            "CS_material.alpha_test: must be \"none\" or \"<comparison> <reference>\"",
        ),
        (
            r#"{"depth_test": "yes"}"#,
            "CS_material.depth_test: must be true or false",
        ),
        (
            r#"{"depth_write": null}"#,
            "CS_material.depth_write: must be true or false",
        ),
        (
            r#"{"two_sided": 0}"#,
            "CS_material.two_sided: must be true or false",
        ),
        (r#"{"fog": []}"#, "CS_material.fog: must be true or false"),
        (
            r#"{"filter": "anisotropic"}"#,
            "CS_material.filter: `anisotropic` is not one of: linear, point",
        ),
        (
            r#"{"mip_filter": "trilinear"}"#,
            "CS_material.mip_filter: `trilinear` is not one of: linear, point, none",
        ),
        (r#"{"lod_bias": "low"}"#, "CS_material.lod_bias: must be a number"),
        (
            r#"{"address": "border"}"#,
            "CS_material.address: `border` is not one of: wrap, clamp, mirror",
        ),
        (
            r#"{"sort_group": "last"}"#,
            "CS_material.sort_group: `last` is not one of: first, normal",
        ),
    ];
    for (text, want) in cases {
        assert_eq!(parse(text).unwrap_err(), want, "{text}");
    }
}

#[test]
fn mesh_021_pass() {
    assert_eq!(parse(r#"{"blend": "opaque"}"#).unwrap().pass(), Pass::Opaque);
    assert_eq!(
        parse(r#"{"blend": {"src": "one", "dst": "zero"}}"#)
            .unwrap()
            .pass(),
        Pass::Transparent
    );
    // Alpha test alone does not move a material out of the opaque pass.
    assert_eq!(
        parse(r#"{"alpha_test": "greater 0"}"#).unwrap().pass(),
        Pass::Opaque
    );
}

#[test]
fn mesh_023_profile_defaults() {
    let engine = MaterialDefaults::default();
    let profile = MaterialDefaults {
        alpha_test: AlphaTest::Compare(Comparison::Greater, 0.0),
        filter: Filter::Linear,
        mip_filter: MipFilter::Linear,
        lod_bias: -1.0,
        address: Address::Wrap,
    };
    let unset = Material::default();
    assert_eq!(unset.alpha_test_or(&engine), AlphaTest::Disabled);
    assert_eq!(
        unset.alpha_test_or(&profile),
        AlphaTest::Compare(Comparison::Greater, 0.0)
    );
    assert_eq!(
        unset.sampling(&profile),
        Sampling {
            filter: Filter::Linear,
            mip_filter: MipFilter::Linear,
            lod_bias: -1.0,
            address: Address::Wrap
        }
    );
    let set =
        parse(r#"{"alpha_test": "none", "filter": "point", "lod_bias": 0.5, "address": "clamp"}"#).unwrap();
    assert_eq!(set.alpha_test_or(&profile), AlphaTest::Disabled);
    let s = set.sampling(&profile);
    assert_eq!(
        (s.filter, s.mip_filter, s.lod_bias, s.address),
        (Filter::Point, MipFilter::Linear, 0.5, Address::Clamp)
    );
}

#[test]
fn mesh_022_frame_timing() {
    let mut c = FrameClock::default();
    assert_eq!(c.frame(), 0);
    c.advance(0.25, 10.0, 4); // 2.5
    assert_eq!(c.frame(), 2);
    c.advance(0.1, 10.0, 4); // 3.5
    assert_eq!(c.frame(), 3);
    c.advance(0.05, 10.0, 4); // 4.0 reaches the count: restart at 0, dropping the fraction
    assert_eq!((c.frame(), c.index()), (0, 0.0));
    c.advance(0.37, 10.0, 4); // 3.7
    assert_eq!(c.frame(), 3);
    c.advance(1.0, 10.0, 4); // 13.7: past the count, restarts at 0 (no wrap-around)
    assert_eq!(c.index(), 0.0);
    c.advance(1.0, 0.0, 4);
    assert_eq!(c.frame(), 0);
}

#[test]
fn json_is_strict() {
    assert!(json::parse(br#"{"lit": true, "lit": false}"#).is_err());
    let v = json::parse(br#"{"texture": "a.ktx2"}"#).unwrap();
    assert!(matches!(v, Value::Object(_)));
}
