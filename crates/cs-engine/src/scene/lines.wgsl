struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) colour: vec3<f32>,
}

@vertex
fn vs_main(@location(0) position: vec4<f32>, @location(1) colour: vec3<f32>) -> VertexOut {
    return VertexOut(position, colour);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.colour, 1.0);
}
