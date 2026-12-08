@group(0) @binding(0) var scene: texture_2d<f32>;

@vertex
fn fullscreen(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4f {
    let xy = vec2f(vec2u(vertex & 1u, vertex >> 1u)) * 4.0 - 1.0;
    return vec4f(xy, 0.0, 1.0);
}

@fragment
fn copy_colour(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    return textureLoad(scene, vec2i(pixel.xy), 0);
}
