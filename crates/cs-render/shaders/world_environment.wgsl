struct Sampling {
    // Address (0 clamp, 1 wrap, 2 border), linear filter, mip filter (none, point, linear), LOD bias.
    mode: vec4f,
    border: vec4f,
    scale: array<vec4f, 8>,
}

@group(0) @binding(0) var<uniform> sampling: Sampling;
@group(0) @binding(1) var image_sampler: sampler;
@group(0) @binding(2) var image0: texture_2d<f32>;
@group(0) @binding(3) var image1: texture_2d<f32>;
@group(0) @binding(4) var image2: texture_2d<f32>;
@group(0) @binding(5) var image3: texture_2d<f32>;
@group(0) @binding(6) var image4: texture_2d<f32>;
@group(0) @binding(7) var image5: texture_2d<f32>;
@group(0) @binding(8) var image6: texture_2d<f32>;
@group(0) @binding(9) var image7: texture_2d<f32>;

struct Weather {
    view: mat4x4f,
    projection: mat4x4f,
    fog_colour: vec4f,
    // Start, end, density, curve (off, linear, exp, exp2).
    fog: vec4f,
    // X and Z of the first tile centre, side length, fog range measure enabled.
    tiling: vec4f,
}

@group(1) @binding(0) var<uniform> weather: Weather;

struct Vertex {
    @location(0) position: vec4f,
    @location(1) colour: vec4f,
    @location(2) uv: vec2f,
    @location(3) image: u32,
}

struct Varyings {
    @builtin(position) position: vec4f,
    @location(0) colour: vec4f,
    @location(1) uv: vec2f,
    @location(2) @interpolate(flat) image: u32,
    @location(3) fog: f32,
}

@vertex
fn sky_vertex(v: Vertex) -> Varyings {
    return Varyings(v.position, v.colour, v.uv, v.image, 1.0);
}

@vertex
fn star_vertex(v: Vertex, @builtin(vertex_index) vertex: u32) -> Varyings {
    // An instanced point list with a portable programmable point size.
    let corners = array(vec2f(-1.0, 1.0), vec2f(1.0, 1.0), vec2f(1.0, -1.0),
                        vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(-1.0, -1.0));
    let offset = corners[vertex] * v.uv;
    return Varyings(v.position + vec4f(offset, 0.0, 0.0), v.colour, vec2f(0.0), 0u, 1.0);
}

fn fog_visibility(eye: vec3f) -> f32 {
    let dist = select(max(-eye.z, 0.0), length(eye), weather.tiling.w != 0.0);
    let density_dist = weather.fog.z * dist;
    switch u32(weather.fog.w) {
        case 1u: {
            if weather.fog.y <= weather.fog.x {
                return select(0.0, 1.0, dist <= weather.fog.x);
            }
            return saturate((weather.fog.y - dist) / (weather.fog.y - weather.fog.x));
        }
        case 2u: { return saturate(exp(-density_dist)); }
        case 3u: { return exp(-density_dist * density_dist); }
        default: { return 1.0; }
    }
}

@vertex
fn weather_vertex(v: Vertex, @builtin(instance_index) tile: u32) -> Varyings {
    let centre = weather.tiling.xy + vec2f(f32(tile % 3u), f32(tile / 3u)) * weather.tiling.z;
    let eye = weather.view * (v.position + vec4f(centre.x, 0.0, centre.y, 0.0));
    return Varyings(weather.projection * eye, v.colour, v.uv, v.image, fog_visibility(eye.xyz));
}

fn texel(image: texture_2d<f32>, position: vec2i, size: vec2i, mip: i32) -> vec4f {
    switch u32(sampling.mode.x) {
        case 1u: { return textureLoad(image, (position + size) % size, mip); }
        case 2u: {
            if any(position < vec2i(0)) || any(position >= size) {
                return sampling.border;
            }
            return textureLoad(image, position, mip);
        }
        default: { return textureLoad(image, clamp(position, vec2i(0), size - 1), mip); }
    }
}

fn sample_mip(image: texture_2d<f32>, uv: vec2f, logical_size: vec2u, mip: i32) -> vec4f {
    let size = max(logical_size >> vec2u(u32(mip)), vec2u(1));
    let coord = uv * vec2f(size);
    if sampling.mode.y == 0.0 {
        return texel(image, vec2i(floor(coord)), vec2i(size), mip);
    }
    let centered = coord - 0.5;
    let origin = vec2i(floor(centered));
    let weight = fract(centered);
    let s = vec2i(size);
    let tl = texel(image, origin, s, mip);
    let tr = texel(image, origin + vec2i(1, 0), s, mip);
    let bl = texel(image, origin + vec2i(0, 1), s, mip);
    let br = texel(image, origin + vec2i(1, 1), s, mip);
    return mix(mix(tl, tr, weight.x), mix(bl, br, weight.x), weight.y);
}

fn sample_image(image: texture_2d<f32>, uv: vec2f, dx: vec2f, dy: vec2f, scale: vec2f) -> vec4f {
    let size = max(vec2u(round(vec2f(textureDimensions(image)) * scale)), vec2u(1));
    let levels = textureNumLevels(image);
    let rho = max(length(dx * vec2f(size)), length(dy * vec2f(size)));
    var lod = 0.0;
    if rho > 0.0 && levels > 1u && sampling.mode.z != 0.0 {
        lod = clamp(log2(rho) + sampling.mode.w, 0.0, f32(levels - 1u));
    }
    if all(scale == vec2f(1.0)) && sampling.mode.x != 2.0 {
        return textureSampleLevel(image, image_sampler, uv, lod);
    }

    // A logical edge can fall inside a padded BC block. Border taps also need
    // software addressing so arbitrary RGBA colours work on any backend.
    var addressed = clamp(uv, vec2f(-1.0), vec2f(2.0));
    if sampling.mode.x == 1.0 {
        addressed = fract(uv);
    } else if sampling.mode.x == 0.0 {
        addressed = saturate(uv);
    }
    if sampling.mode.z == 1.0 {
        return sample_mip(image, addressed, size, i32(floor(lod + 0.5)));
    }
    let lo = i32(floor(lod));
    let hi = min(lo + 1, i32(levels) - 1);
    return mix(sample_mip(image, addressed, size, lo), sample_mip(image, addressed, size, hi), fract(lod));
}

fn shade_sky(v: Varyings) -> vec4f {
    return v.colour * sample_image(image0, v.uv, dpdx(v.uv), dpdy(v.uv), sampling.scale[0].xy);
}

fn apply_weather_fog(rgba: vec4f, visibility: f32) -> vec4f {
    return vec4f(mix(weather.fog_colour.rgb, rgba.rgb, visibility), rgba.a);
}

fn shade_rain(v: Varyings) -> vec4f {
    return apply_weather_fog(v.colour, v.fog);
}

fn weather_texel(uv: vec2f, dx: vec2f, dy: vec2f, image: u32) -> vec4f {
    let scale = sampling.scale[min(image, 7u)].xy;
    switch image {
        case 1u: { return sample_image(image1, uv, dx, dy, scale); }
        case 2u: { return sample_image(image2, uv, dx, dy, scale); }
        case 3u: { return sample_image(image3, uv, dx, dy, scale); }
        case 4u: { return sample_image(image4, uv, dx, dy, scale); }
        case 5u: { return sample_image(image5, uv, dx, dy, scale); }
        case 6u: { return sample_image(image6, uv, dx, dy, scale); }
        case 7u: { return sample_image(image7, uv, dx, dy, scale); }
        default: { return sample_image(image0, uv, dx, dy, scale); }
    }
}

fn shade_weather(v: Varyings) -> vec4f {
    let rgba = v.colour * weather_texel(v.uv, dpdx(v.uv), dpdy(v.uv), v.image);
    return apply_weather_fog(rgba, v.fog);
}

@fragment
fn sky_fragment(v: Varyings) -> @location(0) vec4f {
    return shade_sky(v);
}

@fragment
fn rain_fragment(v: Varyings) -> @location(0) vec4f {
    return shade_rain(v);
}

@fragment
fn weather_fragment(v: Varyings) -> @location(0) vec4f {
    return shade_weather(v);
}
