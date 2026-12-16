//! A project described as JSON, for `nodrix-cli info --json` and the MCP
//! server: everything a script or an AI agent needs to reason about the
//! model without looking at it.

use crate::budget::{measure_scene, Budget, Preset};
use nodrix_core::math::{EulerRot, Mat4, Vec3};
use nodrix_geometry::Mesh;
use nodrix_scene::{ObjectId, Scene};
use serde_json::{json, Value};

/// Round for readable JSON (0.1 mm is plenty for a modeller).
pub fn r4(x: f32) -> f64 {
    if x.is_finite() {
        let v = (x as f64 * 10_000.0).round() / 10_000.0;
        if v == 0.0 { 0.0 } else { v }
    } else {
        0.0
    }
}

pub fn v3(v: Vec3) -> Value {
    json!([r4(v.x), r4(v.y), r4(v.z)])
}

/// An object's mesh with modifiers applied, in its local space.
pub fn baked(scene: &Scene, o: ObjectId) -> Option<Mesh> {
    let obj = scene.object(o);
    Some(crate::app::bake(scene.object_mesh(o)?.clone(), obj.mirror.axes, obj.subdivision, &obj.name))
}

pub fn world_bounds(mesh: &Mesh, m: Mat4) -> Option<(Vec3, Vec3)> {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for v in 0..mesh.vertex_count() as u32 {
        if !mesh.is_deleted(v) {
            let p = m.transform_point3(mesh.position(v));
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    (lo.x <= hi.x).then_some((lo, hi))
}

pub fn preset_name(p: Preset) -> &'static str {
    match p {
        Preset::None => "none",
        Preset::Mobile => "mobile",
        Preset::Web => "web",
        Preset::Pc => "pc",
        Preset::Custom => "custom",
    }
}

pub fn axes_names(axes: [bool; 3]) -> Vec<&'static str> {
    (0..3).filter(|&i| axes[i]).map(|i| ["X", "Y", "Z"][i]).collect()
}

/// Linear colour channel to sRGB (what colour pickers and hex codes use).
pub fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// sRGB channel to linear (how materials are stored).
pub fn to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn hex_color(linear: [f32; 4]) -> String {
    let b = |c: f32| (to_srgb(c) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", b(linear[0]), b(linear[1]), b(linear[2]))
}

/// The whole project: objects (with world size and centre after
/// modifiers), materials, reference images, budget and exact export size.
pub fn scene_json(scene: &Scene, file: &str) -> Value {
    let m = measure_scene(scene);
    let budget = Budget::from_saved(scene.budget);
    let objects: Vec<Value> = scene
        .live_objects()
        .map(|o| {
            let obj = scene.object(o);
            let cage = scene.object_mesh(o);
            let bounds = baked(scene, o).and_then(|b| world_bounds(&b, scene.world_matrix(o)));
            let (rx, ry, rz) = obj.transform.rotation.to_euler(EulerRot::XYZ);
            json!({
                "name": obj.name,
                "visible": obj.visible,
                "parent": obj.parent.map(|p| scene.object(p).name.clone()),
                "cage_vertices": cage.map_or(0, |c| c.live_vertex_count()),
                "cage_faces": cage.map_or(0, |c| c.face_count()),
                "subdivision": obj.subdivision,
                "mirror": axes_names(obj.mirror.axes),
                "smooth": obj.smooth,
                "material": scene.materials.get(obj.material as usize).map(|mt| mt.name.clone()),
                "location": v3(obj.transform.translation),
                "rotation_deg": v3(Vec3::new(rx.to_degrees(), ry.to_degrees(), rz.to_degrees())),
                "scale": v3(obj.transform.scale),
                "dimensions": bounds.map(|(lo, hi)| v3(hi - lo)),
                "center": bounds.map(|(lo, hi)| v3((lo + hi) * 0.5)),
                "bounds_min": bounds.map(|(lo, _)| v3(lo)),
                "bounds_max": bounds.map(|(_, hi)| v3(hi)),
                "export_triangles": m.objects.iter().find(|s| s.object == o).map_or(0, |s| s.triangles),
            })
        })
        .collect();
    let materials: Vec<Value> = scene
        .materials
        .iter()
        .map(|mt| {
            json!({
                "name": mt.name,
                "color": hex_color(mt.base_color),
                "alpha": r4(mt.base_color[3]),
                "metallic": r4(mt.metallic),
                "roughness": r4(mt.roughness),
            })
        })
        .collect();
    let references: Vec<Value> = scene
        .references
        .iter()
        .map(|r| json!({ "name": r.name, "plane": r.plane.name(), "visible": r.visible, "width": r4(r.width), "center": v3(r.center) }))
        .collect();
    let budget = budget.active().then(|| {
        json!({
            "preset": preset_name(budget.preset),
            "max_triangles": budget.max_triangles,
            "max_bytes": budget.max_bytes,
            "usage": r4(budget.usage(&m)),
            "over": budget.usage(&m) > 1.0,
        })
    });
    json!({
        "file": file,
        "units": "meters; Z is up; front view looks along +Y (from -Y); X is to the right",
        "objects": objects,
        "materials": materials,
        "references": references,
        "budget": budget,
        "export": { "glb_bytes": m.bytes, "triangles": m.triangles, "vertices": m.vertices },
    })
}
