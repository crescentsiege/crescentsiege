@group(0) @binding(0) var categories: texture_multisampled_2d<f32>;

@vertex
fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let x = f32(index & 1u) * 4.0 - 1.0;
    let y = f32(index >> 1u) * 4.0 - 1.0;
    return vec4f(x, y, 0.0, 1.0);
}

@fragment
fn resolve_category(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy);
    let samples = i32(textureNumSamples(categories));
    var winner = 0.0;
    var highest = 0u;
    for (var i = 0; i < samples; i++) {
        let category = textureLoad(categories, pixel, i).r;
        var votes = 0u;
        for (var j = 0; j < samples; j++) {
            votes += u32(textureLoad(categories, pixel, j).r == category);
        }
        if votes > highest {
            winner = category;
            highest = votes;
        }
    }
    return vec4f(winner, 0.0, 0.0, 1.0);
}
