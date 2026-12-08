@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;


struct Quad {
    @location(0) rect: vec4f,
    @location(1) uv: vec4f,
    @location(2) colour: vec4f,
    @location(3) mode: u32,
    @location(4) rotation: vec4f,
}

struct Varying {
    @builtin(position) position: vec4f,
    @location(0) texel: vec2f,
    @location(1) @interpolate(flat) colour: vec4f,
    @location(2) @interpolate(flat) mode: u32,
}

@vertex
fn vertex(quad: Quad, @builtin(vertex_index) index: u32) -> Varying {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    // Authored integer edges surround the half-integer pixel and texel centres.
    var position = mix(quad.rect.xy, quad.rect.zw, corner);
    var texel = mix(quad.uv.xy, quad.uv.zw, corner);
    if quad.mode == 2u {
        let centre = (quad.rect.xy + quad.rect.zw) * 0.5;
        let offset = position - centre;
        let r = quad.rotation;
        position = centre + vec2f(r.y * offset.x + r.x * offset.y * r.w, r.y * offset.y - r.x * offset.x * r.z);
    }
    if quad.mode == 3u {
        let points = array(quad.rect.xy, quad.rect.zw, quad.uv.xy, quad.uv.xy);
        position = points[index];
        texel = vec2f(0.0);
    }
    return Varying(
        vec4f(position, 0, 1),
        texel,
        quad.colour,
        quad.mode,
    );
}

@fragment
fn fragment(input: Varying) -> @location(0) vec4f {
    let uv = select(input.texel / vec2f(textureDimensions(image, 0)), input.texel, input.mode == 2u);
    let sampled = textureSampleLevel(image, image_sampler, uv, 0);
    let texel = select(sampled, vec4f(1, 1, 1, sampled.r), input.mode == 1u);
    return texel * input.colour;
}
