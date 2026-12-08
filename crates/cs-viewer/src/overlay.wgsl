@group(0) @binding(0) var ui: texture_2d<f32>;

@vertex
fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let x = f32(index & 1u) * 4.0 - 1.0;
    let y = f32(index >> 1u) * 4.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn gamma(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(ui, vec2<i32>(p.xy), 0);
}

@fragment
fn linear(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = textureLoad(ui, vec2<i32>(p.xy), 0);
    let straight = pixel.rgb / max(pixel.a, 0.00001);
    let rgb = select(
        straight / 12.92,
        pow((straight + 0.055) / 1.055, vec3<f32>(2.4)),
        straight > vec3<f32>(0.04045)
    );
    return vec4<f32>(rgb * pixel.a, pixel.a);
}
