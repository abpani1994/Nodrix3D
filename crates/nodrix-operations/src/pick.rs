//! CPU picking: ray casts against faces and screen-space nearest-element
//! queries. Callers supply a projection closure (local position -> screen
//! pixel) so this module stays independent of camera and renderer types.

use nodrix_core::math::{Vec2, Vec3};
use nodrix_geometry::triangulate::{triangulate_face, TriangulateScratch};
use nodrix_geometry::Mesh;

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

/// Two-sided Moller-Trumbore. Returns the ray parameter.
pub fn ray_triangle(ray: &Ray, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = ray.dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = ray.origin - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = ray.dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// Nearest face hit by the ray: (face, t).
pub fn raycast(mesh: &Mesh, ray: &Ray) -> Option<(u32, f32)> {
    let mut best: Option<(u32, f32)> = None;
    let mut tris = Vec::new();
    let mut s = TriangulateScratch::default();
    for f in 0..mesh.face_count() as u32 {
        tris.clear();
        triangulate_face(mesh, f, &mut tris, &mut s);
        for tri in tris.chunks_exact(3) {
            if let Some(t) = ray_triangle(ray, mesh.position(tri[0]), mesh.position(tri[1]), mesh.position(tri[2])) {
                if best.is_none_or(|b| t < b.1) {
                    best = Some((f, t));
                }
            }
        }
    }
    best
}

/// Whether `p` is visible from `eye` (no face strictly between them).
pub fn is_visible(mesh: &Mesh, eye: Vec3, p: Vec3) -> bool {
    let d = eye - p;
    let len = d.length();
    if len < 1e-9 {
        return true;
    }
    let dir = d / len;
    let eps = 1e-4 * len.max(1.0);
    let ray = Ray { origin: p + dir * eps, dir };
    match raycast(mesh, &ray) {
        Some((_, t)) => t >= len - 2.0 * eps,
        None => true,
    }
}

fn used_vertices(mesh: &Mesh) -> nodrix_core::BitSet {
    let mut used = nodrix_core::BitSet::new(mesh.vertex_count());
    for v in 0..mesh.vertex_count() as u32 {
        used.set(v as usize, !mesh.is_deleted(v));
    }
    used
}

/// Nearest live vertex within `radius` pixels of `mouse` for which
/// `visible` holds.
pub fn pick_vertex(
    mesh: &Mesh,
    project: impl Fn(Vec3) -> Option<Vec2>,
    mouse: Vec2,
    radius: f32,
    visible: impl Fn(Vec3) -> bool,
) -> Option<u32> {
    let live = used_vertices(mesh);
    let mut cands: Vec<(f32, u32)> = live
        .iter_ones()
        .filter_map(|v| {
            let s = project(mesh.position(v as u32))?;
            let d = s.distance(mouse);
            (d <= radius).then_some((d, v as u32))
        })
        .collect();
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    cands.into_iter().take(16).find(|&(_, v)| visible(mesh.position(v))).map(|c| c.1)
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> (f32, f32) {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    ((a + ab * t).distance(p), t)
}

pub fn pick_edge(
    mesh: &Mesh,
    project: impl Fn(Vec3) -> Option<Vec2>,
    mouse: Vec2,
    radius: f32,
    visible: impl Fn(Vec3) -> bool,
) -> Option<u32> {
    let t = &mesh.topology;
    let mut cands: Vec<(f32, u32, f32)> = (0..t.edge_count() as u32)
        .filter_map(|e| {
            let (a, b) = t.edge_vertices(e);
            let sa = project(mesh.position(a))?;
            let sb = project(mesh.position(b))?;
            let (d, u) = seg_dist(mouse, sa, sb);
            (d <= radius).then_some((d, e, u))
        })
        .collect();
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    cands
        .into_iter()
        .take(16)
        .find(|&(_, e, u)| {
            let (a, b) = t.edge_vertices(e);
            visible(mesh.position(a).lerp(mesh.position(b), u))
        })
        .map(|c| c.1)
}

/// Elements whose screen projection falls in the rectangle.
pub fn verts_in_rect(
    mesh: &Mesh,
    project: impl Fn(Vec3) -> Option<Vec2>,
    min: Vec2,
    max: Vec2,
    visible: impl Fn(Vec3) -> bool,
) -> Vec<u32> {
    used_vertices(mesh)
        .iter_ones()
        .map(|v| v as u32)
        .filter(|&v| {
            let p = mesh.position(v);
            project(p).is_some_and(|s| s.cmpge(min).all() && s.cmple(max).all()) && visible(p)
        })
        .collect()
}

pub fn faces_in_rect(
    mesh: &Mesh,
    project: impl Fn(Vec3) -> Option<Vec2>,
    min: Vec2,
    max: Vec2,
    visible: impl Fn(Vec3) -> bool,
) -> Vec<u32> {
    (0..mesh.face_count() as u32)
        .filter(|&f| {
            let c = mesh.face_centroid(f);
            project(c).is_some_and(|s| s.cmpge(min).all() && s.cmple(max).all()) && visible(c)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn ray_hits_front_face() {
        let m = cube(2.0);
        let ray = Ray { origin: Vec3::new(0.0, -5.0, 0.0), dir: Vec3::Y };
        let (f, t) = raycast(&m, &ray).unwrap();
        assert_eq!(f, 2, "-Y face");
        assert!((t - 4.0).abs() < 1e-5);
        assert!(is_visible(&m, Vec3::new(0.0, -5.0, 0.0), Vec3::new(1.0, -1.0, 1.0)));
        assert!(!is_visible(&m, Vec3::new(0.0, -5.0, 0.0), Vec3::new(1.0, 1.0, 0.0)));
    }

    #[test]
    fn screen_pick() {
        let m = cube(2.0);
        // Orthographic top view: x,y -> pixels.
        let proj = |p: Vec3| Some(Vec2::new(p.x * 100.0 + 200.0, -p.y * 100.0 + 200.0));
        let v = pick_vertex(&m, proj, Vec2::new(301.0, 99.0), 10.0, |_| true).unwrap();
        assert!(m.position(v).x > 0.0 && m.position(v).y > 0.0);
        assert!(pick_edge(&m, proj, Vec2::new(200.0, 100.0), 5.0, |_| true).is_some());
        let inside = verts_in_rect(&m, proj, Vec2::splat(250.0), Vec2::splat(350.0), |_| true);
        assert_eq!(inside.len(), 2);
    }
}
