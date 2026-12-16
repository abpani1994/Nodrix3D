// Reference images: a textured quad placed in the scene.
//
// The quad spans [-0.5, 0.5]^2 in its local XY; `ref_params.model` maps it
// to world space (columns: image right * width, image up * height, plane
// normal, centre). Drawn with alpha blending and no depth writes, either
// depth-tested against the model or always on top of it.

struct RefParams {
    model: mat4x4<f32>,
    // x = opacity
    tint: vec4<f32>,
};

@group(2) @binding(0) var ref_tex: texture_2d<f32>;
@group(2) @binding(1) var ref_samp: sampler;
@group(2) @binding(2) var<uniform> ref_params: RefParams;

struct RefOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_ref(@builtin(vertex_index) vi: u32) -> RefOut {
    var c = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0)
    );
    let uv = c[vi];
    let local = vec4<f32>(uv.x - 0.5, uv.y - 0.5, 0.0, 1.0);
    var o: RefOut;
    o.clip = camera.view_proj * ref_params.model * local;
    // Image rows run top to bottom.
    o.uv = vec2<f32>(uv.x, 1.0 - uv.y);
    return o;
}

@fragment
fn fs_ref(in: RefOut) -> @location(0) vec4<f32> {
    let c = textureSample(ref_tex, ref_samp, in.uv);
    return vec4<f32>(c.rgb, c.a * ref_params.tint.x);
}
