// Edit-mode overlays: selected-face tint, edges and vertex dots.
// Edges and points are expanded to screen-space quads in the vertex shader,
// so line width and point size are in pixels and need no geometry shader.

// ---- selected faces ---------------------------------------------------------

@vertex
fn vs_faces(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let tri = vi / 3u;
    if (!face_selected(tri_face[tri])) {
        return offscreen();
    }
    let v = pull_towards_camera(to_view(position(indices[vi])), 0.0008);
    return camera.proj * v;
}

@fragment
fn fs_faces() -> @location(0) vec4<f32> {
    return object.sel_color * vec4<f32>(1.0, 1.0, 1.0, 0.32);
}

// ---- edges ------------------------------------------------------------------

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_edges(@builtin(vertex_index) vi: u32, @builtin(instance_index) e: u32) -> LineOut {
    var o: LineOut;
    let sel = edge_selected(e);
    var a = camera.proj * pull_towards_camera(to_view(position(edges[2u * e])), 0.0015);
    var b = camera.proj * pull_towards_camera(to_view(position(edges[2u * e + 1u])), 0.0015);
    let eps = 1e-5;
    if (a.w < eps && b.w < eps) {
        o.clip = offscreen();
        o.color = vec4<f32>(0.0);
        return o;
    }
    // Clip against the near plane so lines through the camera stay sane.
    if (a.w < eps) {
        a = mix(a, b, (eps - a.w) / (b.w - a.w));
    }
    if (b.w < eps) {
        b = mix(b, a, (eps - b.w) / (a.w - b.w));
    }
    let sa = a.xy / a.w * camera.viewport.xy;
    let sb = b.xy / b.w * camera.viewport.xy;
    var d = sb - sa;
    if (dot(d, d) < 1e-12) {
        d = vec2<f32>(1.0, 0.0);
    }
    d = normalize(d);
    let nrm = vec2<f32>(-d.y, d.x);
    var ends = array<f32, 6>(0.0, 1.0, 1.0, 0.0, 1.0, 0.0);
    var sides = array<f32, 6>(-1.0, -1.0, 1.0, -1.0, 1.0, 1.0);
    var p = select(a, b, ends[vi] > 0.5);
    var width = object.extra.x;
    if (sel) {
        width = width * 1.8;
    }
    let off = nrm * sides[vi] * width * camera.viewport.zw;
    o.clip = vec4<f32>(p.xy + off * p.w, p.z, p.w);
    o.color = select(object.wire_color, object.sel_color, sel);
    return o;
}

@fragment
fn fs_color(in: LineOut) -> @location(0) vec4<f32> {
    return in.color;
}

// ---- vertices -----------------------------------------------------------------

struct PointOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_points(@builtin(vertex_index) vi: u32, @builtin(instance_index) v: u32) -> PointOut {
    var o: PointOut;
    o.uv = vec2<f32>(0.0);
    o.color = vec4<f32>(0.0);
    var c = camera.proj * pull_towards_camera(to_view(position(v)), 0.002);
    if (vert_deleted(v) || c.w < 1e-5) {
        o.clip = offscreen();
        return o;
    }
    let sel = vert_selected(v);
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0)
    );
    let uv = corners[vi];
    var size = object.extra.y;
    if (sel) {
        size = size * 1.4;
    }
    o.clip = vec4<f32>(c.xy + uv * size * camera.viewport.zw * c.w, c.z, c.w);
    o.uv = uv;
    o.color = select(vec4<f32>(0.02, 0.02, 0.02, 1.0), object.sel_color, sel);
    return o;
}

@fragment
fn fs_points(in: PointOut) -> @location(0) vec4<f32> {
    let r = length(in.uv);
    if (r > 1.0) {
        discard;
    }
    return in.color;
}
