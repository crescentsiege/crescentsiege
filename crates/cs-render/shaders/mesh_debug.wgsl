struct Uniforms {
    clip_from_mesh: mat4x4f,
    color: vec4f,
}

@group(0) @binding(0) var<uniform> uniforms: Uniforms;

@vertex
fn vs(@location(0) position: vec3f) -> @builtin(position) vec4f {
    return uniforms.clip_from_mesh * vec4f(position, 1.0);
}

@fragment
fn fs() -> @location(0) vec4f {
    return uniforms.color;
}
