// Solid surface shading.
//
// Flat shading derives the face normal from screen-space derivatives, so a
// flat-shaded mesh needs only a 12-byte position per vertex on the GPU (no
// per-corner normals, no vertex splitting). Smooth shading binds an
// optional normal buffer that is allocated only when used.

struct VsOut {
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(1) nrm: vec3<f32>) -> VsOut {
    var o: VsOut;
    let w = object.model * vec4<f32>(pos, 1.0);
    o.world = w.xyz;
    o.normal = (object.model * vec4<f32>(nrm, 0.0)).xyz;
    o.clip = camera.view_proj * w;
    return o;
}

const PI: f32 = 3.14159265;

fn ggx(n_h: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = n_h * n_h * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn smith(n_v: f32, n_l: f32, a: f32) -> f32 {
    let k = (a + 1.0) * (a + 1.0) / 8.0;
    return (n_v / (n_v * (1.0 - k) + k)) * (n_l / (n_l * (1.0 - k) + k));
}

fn view_dir(world: vec3<f32>) -> vec3<f32> {
    if (camera.params.x > 0.5) {
        // Orthographic: constant direction towards the camera.
        return normalize(vec3<f32>(camera.view[0].z, camera.view[1].z, camera.view[2].z));
    }
    return normalize(camera.eye.xyz - world);
}

// Procedural photo-studio environment, in view space so the lighting
// setup stays put while orbiting (like a turntable shot): a
// pair of tall side softboxes, an overhead box, a white floor card and a dark
// cyclorama. `blur` widens the light edges for rough surfaces.
fn studio(d: vec3<f32>, blur: f32) -> vec3<f32> {
    let e = 0.03 + blur * 0.5;
    // Dark cyclorama, a little lighter toward the horizon.
    var c = vec3<f32>(0.018, 0.018, 0.021) + vec3<f32>(0.035) * (1.0 - abs(d.y));
    // Large softboxes left and right, from below the waist to above the head.
    let side = smoothstep(0.42 - e, 0.62 + e, abs(d.x));
    let tall = smoothstep(-0.70 - e, -0.35, d.y) * smoothstep(0.85 + e, 0.55, d.y);
    c += vec3<f32>(2.6) * side * tall * smoothstep(0.55 + e, 0.0, d.z);
    // Overhead softbox.
    c += vec3<f32>(1.8) * smoothstep(0.72 - e, 0.86 + e, d.y);
    // White floor card: bright reflections under chins and rims.
    c += vec3<f32>(1.1) * smoothstep(-0.50 + e, -0.72 - e, d.y);
    // Small catch light front-left.
    let key = smoothstep(0.93 - e * 0.5, 0.965, dot(d, normalize(vec3<f32>(-0.45, 0.45, 0.77))));
    c += vec3<f32>(1.6) * key;
    return c;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let flat_n = normalize(cross(dpdy(in.world), dpdx(in.world)));
    var n = flat_n;
    if (object.params.x > 0.5) {
        n = normalize(in.normal);
        // extra.w < 0: mirrored copy, whose winding (and so front_facing) is
        // reversed while its transformed normals already point outward.
        if (front != (object.extra.w >= 0.0)) {
            n = -n;
        }
    }
    let v = view_dir(in.world);
    let l = normalize(camera.light.xyz);
    let base = object.color.rgb;
    let n_l = max(dot(n, l), 0.0);
    let hemi = mix(vec3<f32>(0.16, 0.15, 0.14), vec3<f32>(0.34, 0.36, 0.40), n.z * 0.5 + 0.5);

    var color: vec3<f32>;
    if (object.params.w < 0.5) {
        // Studio: soft key + fill + hemisphere, modelling-friendly contrast.
        let fill = max(dot(n, normalize(vec3<f32>(-l.x, -l.y, 0.3))), 0.0) * 0.25;
        let h = normalize(l + v);
        let spec = pow(max(dot(n, h), 0.0), 48.0) * 0.12;
        color = base * (hemi * 0.95 + vec3<f32>(n_l * 0.5 + fill)) + vec3<f32>(spec);
    } else {
        // Material preview: metallic-roughness GGX with one light + ambient.
        let metallic = clamp(object.params.y, 0.0, 1.0);
        let rough = clamp(object.params.z, 0.04, 1.0);
        let a = rough * rough;
        let h = normalize(l + v);
        let n_v = max(dot(n, v), 1e-4);
        let n_h = max(dot(n, h), 0.0);
        let v_h = max(dot(v, h), 0.0);
        let f0 = mix(vec3<f32>(0.04), base, metallic);
        let f = f0 + (1.0 - f0) * pow(1.0 - v_h, 5.0);
        let spec = ggx(n_h, a) * smith(n_v, n_l, a) * f / max(4.0 * n_v * n_l, 1e-4);
        let kd = (1.0 - f) * (1.0 - metallic);
        let radiance = vec3<f32>(camera.light.w * 3.0);
        let direct = (kd * base / PI + spec) * radiance * n_l;
        let fr = f0 + (max(vec3<f32>(1.0 - rough), f0) - f0) * pow(1.0 - n_v, 5.0);
        // Image-based reflection from the studio environment.
        let r_world = reflect(-v, n);
        let r_view = normalize((camera.view * vec4<f32>(r_world, 0.0)).xyz);
        let n_view = normalize((camera.view * vec4<f32>(n, 0.0)).xyz);
        let env_spec = studio(r_view, rough) * (1.0 - rough * 0.6);
        let env_diff = studio(n_view, 1.0) * 0.25 + hemi * 0.6;
        let ambient = kd * base * env_diff + fr * env_spec;
        color = direct * 0.35 + ambient;
        // Filmic-ish tone map.
        color = color / (color + vec3<f32>(0.6)) * 1.6;
    }
    return vec4<f32>(color, object.extra.z);
}
