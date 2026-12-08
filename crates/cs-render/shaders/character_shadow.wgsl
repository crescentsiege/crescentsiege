struct Mask {
    clip_from_model: mat4x4f,
    alpha: f32,
    size: f32,
}

@group(0) @binding(0) var<uniform> mask: Mask;

@vertex
fn project(@location(0) position: vec3f) -> @builtin(position) vec4f {
    let projected = mask.clip_from_model * vec4f(position, 1.0);
    return vec4f(projected.xy, 0.0, 1.0);
}

@vertex
fn splat(@location(0) position: vec3f) -> @builtin(position) vec4f {
    let projected = mask.clip_from_model * vec4f(position, 1.0);
    // The projection's second axis is -Z, so mask row zero borders +Z.
    let texel = trunc((projected.xy * 0.5 + 0.5) * mask.size);
    if projected.z < 0.0 || any(texel < vec2f(1.0)) || any(texel >= vec2f(mask.size)) {
        return vec4f(2.0, 2.0, 0.0, 1.0);
    }
    let centre = (texel + 0.5) * (2.0 / mask.size) - 1.0;
    return vec4f(centre.x, -centre.y, 0.0, 1.0);
}

@fragment
fn silhouette() -> @location(0) vec4f {
    return vec4f(0.0, 0.0, 0.0, mask.alpha);
}
