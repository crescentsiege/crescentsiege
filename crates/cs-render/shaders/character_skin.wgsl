struct SourceVertex {
    attributes: array<u32, 15>,
    first_influence: u32,
    end_influence: u32,
    static_normals: u32,
}

struct Influence {
    joint: u32,
    weight: f32,
}

struct Workgroup {
    source_start: u32,
    influence_start: u32,
    palette_start: u32,
    output_start: u32,
    count: u32,
}

@group(0) @binding(0) var<storage, read> source: array<SourceVertex>;
@group(0) @binding(1) var<storage, read> influences: array<Influence>;
@group(0) @binding(2) var<storage, read> palette: array<mat4x4f>;
// MeshVertexLayout: the classic attributes followed by unused JOINTS_0 and WEIGHTS_0.
@group(0) @binding(3) var<storage, read_write> output: array<array<u32, 21>>;

@group(0) @binding(4) var<storage, read> workgroups: array<Workgroup>;

@compute @workgroup_size(64)
fn skin(@builtin(workgroup_id) group_id: vec3u, @builtin(local_invocation_index) vertex: u32) {
    let group = workgroups[group_id.x];
    if vertex >= group.count {
        return;
    }
    let input = source[group.source_start + vertex];
    var result: array<u32, 21>;
    for (var i = 0u; i < 15u; i += 1u) {
        result[i] = input.attributes[i];
    }
    if input.first_influence != input.end_influence {
        let position = vec4f(bitcast<vec3f>(vec3u(result[0], result[1], result[2])), 1.0);
        let normal = vec4f(bitcast<vec3f>(vec3u(result[3], result[4], result[5])), 0.0);
        var skinned_position = vec3f(0.0);
        var skinned_normal = vec3f(0.0);
        for (var i = input.first_influence; i < input.end_influence; i += 1u) {
            let influence = influences[group.influence_start + i];
            let joint = palette[group.palette_start + influence.joint];
            skinned_position += influence.weight * (joint * position).xyz;
            if input.static_normals == 0u {
                skinned_normal += influence.weight * (joint * normal).xyz;
            }
        }
        let p = bitcast<vec3u>(skinned_position);
        result[0] = p.x;
        result[1] = p.y;
        result[2] = p.z;
        if input.static_normals == 0u {
            let n = bitcast<vec3u>(skinned_normal);
            result[3] = n.x;
            result[4] = n.y;
            result[5] = n.z;
        }
    }
    output[group.output_start + vertex] = result;
}
