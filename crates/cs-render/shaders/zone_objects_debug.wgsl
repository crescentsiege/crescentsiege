@group(0) @binding(0) var<uniform> clip_from_world: mat4x4f;

struct Output {
    @builtin(position) position: vec4f,
    @location(0) colour: vec3f,
}

@vertex fn vertex(@location(0) world: vec3f, @location(1) colour: vec3f) -> Output {
    return Output(clip_from_world * vec4f(world, 1.0), colour);
}

@fragment fn fragment(input: Output) -> @location(0) vec4f {
    return vec4f(input.colour, 1.0);
}
