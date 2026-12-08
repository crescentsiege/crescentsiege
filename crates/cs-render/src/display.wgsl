@group(0) @binding(0) var scene: texture_2d<f32>;

override linear_scene: bool;
override srgb_output: bool;
override brightness: f32;

@vertex
fn fullscreen(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
    let positions = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(positions[vertex], 0, 1);
}

fn encode_srgb(rgb: vec3f) -> vec3f {
    return select(1.055 * pow(rgb, vec3f(1.0 / 2.4)) - 0.055, 12.92 * rgb, rgb <= vec3f(0.0031308));
}

fn decode_srgb(rgb: vec3f) -> vec3f {
    return select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
}

@fragment
fn display(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let color = textureLoad(scene, vec2i(pixel.xy), 0);
    var rgb = clamp(color.rgb, vec3f(0), vec3f(1));
    if brightness == 1.0 && linear_scene == srgb_output {
        return vec4f(rgb, color.a);
    }
    if linear_scene {
        rgb = encode_srgb(rgb);
    }
    rgb = pow(clamp(rgb, vec3f(0), vec3f(1)), vec3f(brightness));
    if srgb_output {
        // The attachment will encode this value on store.
        rgb = decode_srgb(rgb);
    }
    return vec4f(rgb, color.a);
}
