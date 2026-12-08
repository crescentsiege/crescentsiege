
// WRN-020–023 and WRN-041–042. Uses the classic light, fog and sampler functions.
const TERRAIN_CELL: u32 = 2u;
const LIGHT_MAP: u32 = 3u;
const RIVER: u32 = 4u;
const POND: u32 = 5u;

struct WorldVaryings {
    @builtin(position) clip: vec4f,
    @location(0) colour: vec4f,
    @location(1) uv0: vec2f,
    @location(2) uv2: vec2f,
    @location(3) fog: f32,
    @location(4) patch_position: vec2f,
    @location(5) @interpolate(flat) cell: vec2f,
}

@vertex
fn world_vertex(vertex: Vertex) -> WorldVaryings {
    let position = vec4f(vertex.position, 1.0);
    let eye_position = draw.view * position;
    var out: WorldVaryings;
    out.clip = draw.projection * eye_position;
    out.colour = vec4f(1.0);
    out.uv0 = vertex.uv0;
    out.uv2 = select(vertex.uv0, vertex.uv1, draw.stages.y == 1u);
    out.fog = fog_visibility(eye_position.xyz);
    out.patch_position = vertex.colour.xy;
    out.cell = vertex.colour.zw;

    // These are identity-transform, non-specular materials. Water uses the mesh's
    // diffuse reflectance, while terrain uses the material's white reflectance.
    if draw.lighting.z != 0u {
        let reflected = draw.mip_filter.y == RIVER || draw.mip_filter.y == POND;
        let reflectance = select(draw.material_diffuse, vertex.colour, reflected);
        // REN-021 preserves each terrain sample's stored magnitude unless normalization is enabled.
        let sample_normal = vertex.normal;
        let normal = select(sample_normal, unit(sample_normal), draw.lighting.y != 0u);
        var ambient = draw.ambient.xyz;
        var diffuse = vec3f(0.0);
        for (var i = 0u; i < draw.lighting.x; i += 1u) {
            let light = draw.lights[i];
            let ray = light_at(light, position.xyz);
            if ray.w > 0.0 {
                ambient += ray.w * light.ambient.xyz;
                diffuse += ray.w * saturate(dot(normal, ray.xyz)) * light.diffuse.xyz;
            }
        }
        let lit = draw.material_ambient.xyz * ambient + reflectance.xyz * diffuse;
        out.colour = vec4f(saturate(lit), reflectance.a);
    }
    return out;
}

fn shade_world(in: WorldVaryings) -> vec4f {
    let mode = draw.mip_filter.y;
    let uv = select(in.uv0, in.patch_position, mode == LIGHT_MAP);
    let has_first = draw.mip_filter.w != 0u;
    var texel = vec4f(1.0);
    if has_first {
        texel = sample_stage(first_texture, uv, draw.uv_scales.xy);
    }

    if draw.stages.x != 0u {
        let second = sample_stage(second_texture, in.uv2, draw.uv_scales.zw);
        // If only one terrain layer is available, use it as the cell's texture.
        var rgb = second.rgb;
        if has_first {
            rgb = saturate(combine_texture(texel.rgb, second, draw.stages.x));
        }
        // The river's surface alpha comes from stage 1 (the second bound texture).
        texel = vec4f(rgb, select(texel.a, second.a, mode == RIVER));
    }
    if mode == RIVER && draw.stages.x == 0u {
        texel.a = 1.0;
    }
    // Cells without a colour-map record can texture a coarse fan without changing its shape.
    // Sample before discarding so the entire fragment quad contributes to LOD derivatives.
    // A pixel on the outer patch edge can belong to this triangle under the
    // rasterizer's fill rule. Keep the outer edge of the last cell closed.
    let cell = clamp(floor(in.patch_position), vec2f(0.0), vec2f(7.0));
    if mode == TERRAIN_CELL && any(cell != in.cell) {
        discard;
    }
    let alpha = texel.a * select(in.colour.a, draw.reference_bias.z, mode == LIGHT_MAP);
    if !alpha_passes(alpha) {
        discard;
    }
    let lit = texel.rgb * in.colour.rgb;
    return vec4f(mix(draw.fog_colour.rgb, lit, in.fog), alpha);
}

@fragment
fn world_fragment(in: WorldVaryings) -> @location(0) vec4f {
    return shade_world(in);
}
