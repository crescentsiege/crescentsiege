
struct EffectVertex {
    @location(0) position: vec3f,
    @location(3) uv: vec2f,
    @location(5) colour: vec4f,
}

@vertex
fn effect_vertex(vertex: EffectVertex) -> Varyings {
    let world = draw.model * vec4f(vertex.position, 1.0);
    let eye_position = draw.view * world;
    var out: Varyings;
    out.clip = draw.projection * eye_position;
    out.colour = vertex.colour;
    out.uv0 = vertex.uv;
    // Shape effects replace the mesh's vertex colours and scroll UV0 (FXR-052).
    if draw.mip_filter.z != 0u {
        out.colour = vec4f(vec3f(1.0), draw.material_diffuse.a);
        out.uv0 += draw.reference_bias.zw;
    }
    if draw.lighting.z != 0u {
        // Effect vertices have no normals. Only ambient light contributes to RGB.
        var ambient = draw.ambient.xyz;
        for (var i = 0u; i < draw.lighting.x; i += 1u) {
            let light = draw.lights[i];
            ambient += light_at(light, world.xyz).w * light.ambient.xyz;
        }
        out.colour = vec4f(saturate(draw.material_ambient.xyz * ambient), out.colour.a);
    }
    out.specular = vec3f(0.0);
    out.uv2 = out.uv0;
    out.fog = fog_visibility(eye_position.xyz);
    return out;
}
