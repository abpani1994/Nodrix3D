// Procedural ground grid on the XY plane (Z up) with coloured axes.

struct GridOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vs_grid(@builtin(vertex_index) vi: u32) -> GridOut {
    var c = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0)
    );
    let ext = camera.params.y;
    let centre = floor(camera.eye.xy / 10.0) * 10.0;
    let w = vec3<f32>(centre + c[vi] * ext, 0.0);
    var o: GridOut;
    o.world = w;
    o.clip = camera.view_proj * vec4<f32>(w, 1.0);
    return o;
}

fn grid_line(p: vec2<f32>, scale: f32) -> f32 {
    let q = p / scale;
    let w = fwidth(q);
    let g = abs(fract(q - 0.5) - 0.5) / max(w, vec2<f32>(1e-6));
    return 1.0 - min(min(g.x, g.y), 1.0);
}

@fragment
fn fs_grid(in: GridOut) -> @location(0) vec4<f32> {
    let p = in.world.xy;
    let minor = grid_line(p, 1.0);
    let major = grid_line(p, 10.0);
    let fw = fwidth(p);
    let ax = 1.0 - min(abs(p.y) / max(fw.y, 1e-6), 1.0); // X axis (y = 0)
    let ay = 1.0 - min(abs(p.x) / max(fw.x, 1e-6), 1.0); // Y axis (x = 0)
    let d = length(in.world - camera.eye.xyz);
    let ext = camera.params.y;
    let fade = 1.0 - smoothstep(ext * 0.25, ext * 0.95, d);

    var col = vec3<f32>(0.42, 0.42, 0.44);
    var a = max(minor * 0.22, major * 0.42);
    if (ax > 0.0) {
        col = mix(col, vec3<f32>(0.85, 0.22, 0.25), ax);
        a = max(a, ax * 0.9);
    }
    if (ay > 0.0) {
        col = mix(col, vec3<f32>(0.40, 0.75, 0.18), ay);
        a = max(a, ay * 0.9);
    }
    if (a * fade < 0.003) {
        discard;
    }
    return vec4<f32>(col, a * fade);
}
