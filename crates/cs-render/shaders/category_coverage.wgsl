// The minimum contribution in working-channel units for the category pass.
const ADDITIVE_THRESHOLD: f32 = 1.0 / 255.0;
const ALPHA_THRESHOLD: f32 = 1.0 / 255.0;

// 0 is opaque, 1 is alpha blending, and 2–7 are additive source factors.
override coverage_mode: u32;

fn category_pixel(category: f32, shaded: vec4f) -> vec4f {
    var visible = true;
    switch coverage_mode {
        case 0u: {}
        case 1u: { visible = shaded.a > ALPHA_THRESHOLD; }
        default: {
            var factor = vec3f(1.0);
            switch coverage_mode {
                case 2u: { factor = vec3f(0.0); }
                case 4u: { factor = shaded.rgb; }
                case 5u: { factor = 1.0 - shaded.rgb; }
                case 6u: { factor = vec3f(shaded.a); }
                case 7u: { factor = vec3f(1.0 - shaded.a); }
                default: {}
            }
            let added = shaded.rgb * factor;
            visible = max(max(added.r, added.g), added.b) > ADDITIVE_THRESHOLD;
        }
    }
    // A zero blend weight preserves the previous category, while keeping the actual depth write.
    return vec4f(category / 255.0, 0.0, 0.0, select(0.0, 1.0, visible && category != 0.0));
}
