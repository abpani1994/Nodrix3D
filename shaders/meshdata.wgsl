// Per-mesh storage bindings shared by the overlay pipelines. Selection and
// deletion flags are packed bitsets (1 bit per element), uploaded straight
// from the CPU-side BitSet words.

@group(2) @binding(0) var<storage, read> positions: array<f32>;
@group(2) @binding(1) var<storage, read> indices: array<u32>;
@group(2) @binding(2) var<storage, read> tri_face: array<u32>;
@group(2) @binding(3) var<storage, read> edges: array<u32>;
@group(2) @binding(4) var<storage, read> vert_sel: array<u32>;
@group(2) @binding(5) var<storage, read> vert_dead: array<u32>;
@group(2) @binding(6) var<storage, read> edge_sel: array<u32>;
@group(2) @binding(7) var<storage, read> face_sel: array<u32>;

fn position(i: u32) -> vec3<f32> {
    return vec3<f32>(positions[3u * i], positions[3u * i + 1u], positions[3u * i + 2u]);
}

fn vert_selected(i: u32) -> bool {
    return ((vert_sel[i >> 5u] >> (i & 31u)) & 1u) == 1u;
}
fn vert_deleted(i: u32) -> bool {
    return ((vert_dead[i >> 5u] >> (i & 31u)) & 1u) == 1u;
}
fn edge_selected(i: u32) -> bool {
    return ((edge_sel[i >> 5u] >> (i & 31u)) & 1u) == 1u;
}
fn face_selected(i: u32) -> bool {
    return ((face_sel[i >> 5u] >> (i & 31u)) & 1u) == 1u;
}

fn to_view(p: vec3<f32>) -> vec4<f32> {
    return camera.view * object.model * vec4<f32>(p, 1.0);
}
