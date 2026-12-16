// Shared declarations, prepended to every Nodrix shader.

struct Camera {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x = width, y = height, z = 1/width, w = 1/height (pixels)
    viewport: vec4<f32>,
    // xyz = key light direction (world, towards light), w = intensity
    light: vec4<f32>,
    // x = orthographic flag, y = grid extent, z = view distance, w = unused
    params: vec4<f32>,
};

struct Object {
    model: mat4x4<f32>,
    color: vec4<f32>,
    // x = smooth shading, y = metallic, z = roughness, w = shading model (0 studio, 1 material)
    params: vec4<f32>,
    wire_color: vec4<f32>,
    sel_color: vec4<f32>,
    // x = edge width px, y = point size px, z = surface alpha, w = unused
    extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var<uniform> object: Object;

// Move a view-space point slightly towards the camera so overlays win the
// depth test against the surface they sit on, without z-fighting.
fn pull_towards_camera(v: vec4<f32>, amount: f32) -> vec4<f32> {
    if (camera.params.x > 0.5) {
        return vec4<f32>(v.xy, v.z + amount * camera.params.z, v.w);
    }
    return vec4<f32>(v.xyz * (1.0 - amount), v.w);
}

fn offscreen() -> vec4<f32> {
    return vec4<f32>(2.0, 2.0, 2.0, 1.0);
}
