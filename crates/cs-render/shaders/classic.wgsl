struct Light {
    position_kind: vec4f,
    direction_range: vec4f,
    attenuation: vec4f,
    cone: vec4f,
    diffuse: vec4f,
    specular: vec4f,
    ambient: vec4f,
}

struct Draw {
    model: mat4x4f,
    normal_matrix: mat4x4f,
    view: mat4x4f,
    projection: mat4x4f,
    eye: vec4f, // xyz position, w diagnostic world category
    ambient: vec4f,
    material_diffuse: vec4f,
    material_ambient: vec4f,
    material_specular: vec4f,
    emissive: vec4f,
    fog_colour: vec4f,
    // Fog start, end, density and specular exponent.
    fog_power: vec4f,
    // Alpha test reference and LOD bias.
    reference_bias: vec4f,
    uv_scales: vec4f,
    // Light count, normalise normals, lit, fog mode.
    lighting: vec4u,
    // Range fog, base texture mode, alpha source, alpha test comparison.
    fragment: vec4u,
    // Stage 2 mode, stage 2 UV source, address mode, point filter.
    stages: vec4u,
    // Mip filter, world draw mode, effect mesh flag, base stage kind (absent, material, override).
    mip_filter: vec4u,
    lights: array<Light, 8>,
}

@group(0) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(1) var first_texture: texture_2d<f32>;
@group(1) @binding(2) var second_texture: texture_2d<f32>;
@group(1) @binding(3) var material_sampler: sampler;

struct Vertex {
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) normal_scale: f32,
    @location(3) uv0: vec2f,
    @location(4) uv1: vec2f,
    @location(5) colour: vec4f,
}

struct Varyings {
    @builtin(position) clip: vec4f,
    @location(0) colour: vec4f,
    @location(1) specular: vec3f,
    @location(2) uv0: vec2f,
    @location(3) uv2: vec2f,
    @location(4) fog: f32,
}

fn unit(v: vec3f) -> vec3f {
    let magnitude = length(v);
    if magnitude > 0.0 {
        return v / magnitude;
    }
    return vec3f(0.0);
}

// Direction toward the light in xyz, and the combined distance/cone attenuation in w.
fn light_at(light: Light, position: vec3f) -> vec4f {
    if light.position_kind.w == 0.0 {
        return vec4f(-light.direction_range.xyz, 1.0);
    }
    let delta = light.position_kind.xyz - position;
    let distance = length(delta);
    let direction = unit(delta);
    let denominator = dot(light.attenuation.xyz, vec3f(1.0, distance, distance * distance));
    if distance > light.direction_range.w || denominator <= 0.0 {
        return vec4f(0.0);
    }
    var cone = 1.0;
    if light.position_kind.w == 2.0 {
        let cosine = dot(-direction, light.direction_range.xyz);
        if cosine >= light.cone.x {
            cone = 1.0;
        } else if cosine <= light.cone.y {
            cone = 0.0;
        } else if light.cone.z > 0.0 {
            cone = pow((cosine - light.cone.y) / (light.cone.x - light.cone.y), light.cone.z);
        }
    }
    return vec4f(direction, cone / denominator);
}

fn fog_visibility(eye_position: vec3f) -> f32 {
    let distance = select(max(-eye_position.z, 0.0), length(eye_position), draw.fragment.x != 0u);
    let start = draw.fog_power.x;
    let end = draw.fog_power.y;
    let density_distance = draw.fog_power.z * distance;
    switch draw.lighting.w {
        case 1u: {
            if end <= start {
                return select(0.0, 1.0, distance <= start);
            }
            return clamp((end - distance) / (end - start), 0.0, 1.0);
        }
        case 2u: { return clamp(exp(-density_distance), 0.0, 1.0); }
        case 3u: { return exp(-density_distance * density_distance); }
        default: { return 1.0; }
    }
}

@vertex
fn vertex_main(vertex: Vertex) -> Varyings {
    let world = draw.model * vec4f(vertex.position, 1.0);
    let eye_position = draw.view * world;
    let to_eye = unit(draw.eye.xyz - world.xyz);
    var normal = (draw.normal_matrix * vec4f(vertex.normal * vertex.normal_scale, 0.0)).xyz;
    if draw.lighting.y != 0u {
        normal = unit(normal);
    }

    var out: Varyings;
    out.clip = draw.projection * eye_position;
    out.colour = vertex.colour;
    out.specular = vec3f(0.0);
    if draw.lighting.z != 0u {
        var ambient = draw.ambient.xyz;
        var diffuse = vec3f(0.0);
        var specular = vec3f(0.0);
        for (var i = 0u; i < draw.lighting.x; i += 1u) {
            let light = draw.lights[i];
            let ray = light_at(light, world.xyz);
            if ray.w > 0.0 {
                ambient += ray.w * light.ambient.xyz;
                diffuse += ray.w * saturate(dot(normal, ray.xyz)) * light.diffuse.xyz;
                if draw.fog_power.w > 0.0 {
                    let halfway = unit(ray.xyz + to_eye);
                    specular += ray.w * pow(max(dot(normal, halfway), 0.0), draw.fog_power.w)
                        * light.specular.xyz;
                }
            }
        }
        let colour = draw.material_ambient.xyz * ambient + draw.material_diffuse.xyz * diffuse
            + draw.emissive.xyz;
        out.colour = vec4f(saturate(colour), draw.material_diffuse.a);
        out.specular = saturate(draw.material_specular.xyz * specular);
    }
    out.uv0 = vertex.uv0;
    out.uv2 = vertex.uv0;
    if draw.stages.y == 1u {
        out.uv2 = vertex.uv1;
    } else if draw.stages.y == 2u {
        let eye_normal = unit((draw.view * vec4f(normal, 0.0)).xyz);
        let reflected = reflect(unit(eye_position.xyz), eye_normal);
        out.uv2 = vec2f(0.5) + vec2f(0.5, -0.5) * reflected.xy;
    }
    out.fog = fog_visibility(eye_position.xyz);
    return out;
}

// Fold before converting to integer coordinates. Address each bilinear tap in the logical
// mip separately so filtering across a repeat seam reads the opposite edge of the artwork.
fn logical_uv(uv: vec2f) -> vec2f {
    switch draw.stages.z {
        case 0u: { return fract(uv); }
        case 2u: { return 1.0 - abs(fract(uv * 0.5) * 2.0 - 1.0); }
        default: { return saturate(uv); }
    }
}

fn texel(texture: texture_2d<f32>, position: vec2i, size: vec2i, mip: i32) -> vec4f {
    if draw.stages.z == 0u {
        return textureLoad(texture, ((position + size) % size), mip);
    }
    // After folding mirror UVs, only the immediately adjacent reflected edge tap can
    // extend outside the logical image. It reads the edge texel, as in clamp mode.
    return textureLoad(texture, clamp(position, vec2i(0), size - 1), mip);
}

fn sample_mip(texture: texture_2d<f32>, uv: vec2f, logical_size: vec2u, mip: i32) -> vec4f {
    let size = max(logical_size >> vec2u(u32(mip)), vec2u(1));
    let coord = uv * vec2f(size);
    if draw.stages.w != 0u {
        return texel(texture, vec2i(floor(coord)), vec2i(size), mip);
    }
    let centered = coord - 0.5;
    let origin = vec2i(floor(centered));
    let weight = fract(centered);
    let tl = texel(texture, origin, vec2i(size), mip);
    let tr = texel(texture, origin + vec2i(1, 0), vec2i(size), mip);
    let bl = texel(texture, origin + vec2i(0, 1), vec2i(size), mip);
    let br = texel(texture, origin + vec2i(1, 1), vec2i(size), mip);
    return mix(mix(tl, tr, weight.x), mix(bl, br, weight.x), weight.y);
}

fn sample_stage(texture: texture_2d<f32>, uv: vec2f, scale: vec2f) -> vec4f {
    // Use one LOD calculation for hardware and padded sampling. Hardware implicit
    // LOD approximations vary by backend and can change the trilinear weights.
    let size = max(vec2u(round(vec2f(textureDimensions(texture)) * scale)), vec2u(1));
    let levels = textureNumLevels(texture);
    let dx = dpdx(uv) * vec2f(size);
    let dy = dpdy(uv) * vec2f(size);
    var lod = 0.0;
    if draw.mip_filter.x != 2u && levels > 1u {
        let rho = max(length(dx), length(dy));
        if rho > 0.0 {
            lod = clamp(log2(rho) + draw.reference_bias.y, 0.0, f32(levels - 1u));
        }
    }
    if all(scale == vec2f(1.0)) {
        return textureSampleLevel(texture, material_sampler, uv, lod);
    }
    // The logical dimensions change by integer division at each mip. Scaling the
    // top-level UV for every mip would include padding at some levels.
    let addressed = logical_uv(uv);
    if levels == 1u || draw.mip_filter.x == 2u {
        return sample_mip(texture, addressed, size, 0);
    }
    if draw.mip_filter.x == 1u {
        return sample_mip(texture, addressed, size, i32(floor(lod + 0.5)));
    }
    let lo = i32(floor(lod));
    let hi = min(lo + 1, i32(levels) - 1);
    return mix(sample_mip(texture, addressed, size, lo), sample_mip(texture, addressed, size, hi), fract(lod));
}

fn alpha_passes(alpha: f32) -> bool {
    let reference = draw.reference_bias.x;
    switch draw.fragment.w {
        case 1u: { return false; }
        case 2u: { return alpha < reference; }
        case 3u: { return alpha == reference; }
        case 4u: { return alpha <= reference; }
        case 5u: { return alpha > reference; }
        case 6u: { return alpha != reference; }
        case 7u: { return alpha >= reference; }
        default: { return true; }
    }
}

fn combine_texture(colour: vec3f, texel: vec4f, mode: u32) -> vec3f {
    switch mode {
        case 1u: { return colour * texel.rgb; }
        case 2u: { return colour * (2.0 * texel.rgb); }
        case 3u: { return colour + texel.rgb; }
        case 4u: { return mix(colour, texel.rgb, texel.a); }
        case 5u: { return texel.rgb; }
        case 6u: { return colour + texel.rgb - 0.5; }
        case 7u: { return colour * texel.rgb + colour; }
        case 8u: { return texel.rgb * texel.rgb; }
        default: { return colour; }
    }
}

fn shade_classic(in: Varyings) -> vec4f {
    var colour = in.colour.rgb;
    var alpha = in.colour.a;
    if draw.mip_filter.w != 0u {
        let first = sample_stage(first_texture, in.uv0, draw.uv_scales.xy);
        colour = combine_texture(colour, first, draw.fragment.y);
        if draw.mip_filter.w == 1u {
            colour = saturate(colour);
        }
        switch draw.fragment.z {
            case 0u: { alpha = first.a; }
            case 2u: { alpha *= first.a; }
            default: {}
        }
    }
    if draw.stages.x != 0u {
        let second = sample_stage(second_texture, in.uv2, draw.uv_scales.zw);
        colour = combine_texture(colour, second, draw.stages.x);
    }
    if !alpha_passes(alpha) {
        discard;
    }
    colour = saturate(colour + in.specular);
    if draw.lighting.w != 0u {
        colour = mix(draw.fog_colour.rgb, colour, in.fog);
    }
    // Effect mesh draws use reference_bias.zw for UV scroll.
    let opacity = select(draw.reference_bias.w, 1.0, draw.mip_filter.z != 0u);
    return vec4f(colour, alpha * opacity);
}

@fragment
fn fragment_main(in: Varyings) -> @location(0) vec4f {
    return shade_classic(in);
}
