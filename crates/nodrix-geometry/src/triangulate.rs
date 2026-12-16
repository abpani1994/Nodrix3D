//! Polygon triangulation for render extraction and picking.
//!
//! Triangles pass through; quads pick the diagonal that keeps both halves
//! front-facing (handles concave quads); larger n-gons use ear clipping in
//! the polygon's Newell plane, falling back to a fan if clipping stalls.

use crate::Mesh;
use nodrix_core::math::{Vec2, Vec3};

/// Reusable buffers so per-frame or per-edit extraction does not allocate.
#[derive(Default)]
pub struct TriangulateScratch {
    verts: Vec<u32>,
    pts: Vec<Vec2>,
    ring: Vec<usize>,
}

/// Append triangles of face `f` (as vertex indices) to `out`. Returns the
/// number of triangles written.
pub fn triangulate_face(mesh: &Mesh, f: u32, out: &mut Vec<u32>, s: &mut TriangulateScratch) -> usize {
    s.verts.clear();
    s.verts.extend(mesh.topology.face_vertices(f));
    let v = &s.verts;
    match v.len() {
        3 => {
            out.extend_from_slice(&[v[0], v[1], v[2]]);
            1
        }
        4 => {
            let p: [Vec3; 4] = [mesh.position(v[0]), mesh.position(v[1]), mesh.position(v[2]), mesh.position(v[3])];
            let n = mesh.face_area_vector(f);
            let a = (p[1] - p[0]).cross(p[2] - p[0]).dot(n);
            let b = (p[2] - p[0]).cross(p[3] - p[0]).dot(n);
            if a > 0.0 && b > 0.0 || n.length_squared() == 0.0 {
                out.extend_from_slice(&[v[0], v[1], v[2], v[0], v[2], v[3]]);
            } else {
                out.extend_from_slice(&[v[1], v[2], v[3], v[1], v[3], v[0]]);
            }
            2
        }
        k => {
            let n = mesh.face_area_vector(f).normalize_or_zero();
            if k > 256 || n == Vec3::ZERO {
                return fan(v, out);
            }
            let u = n.any_orthonormal_vector();
            let w = n.cross(u);
            s.pts.clear();
            s.pts.extend(v.iter().map(|&i| {
                let p = mesh.position(i);
                Vec2::new(p.dot(u), p.dot(w))
            }));
            s.ring.clear();
            s.ring.extend(0..k);
            ear_clip(&s.pts, &mut s.ring, v, out);
            k - 2
        }
    }
}

fn fan(v: &[u32], out: &mut Vec<u32>) -> usize {
    for i in 1..v.len() - 1 {
        out.extend_from_slice(&[v[0], v[i], v[i + 1]]);
    }
    v.len() - 2
}

#[inline]
fn cross2(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b - a).perp_dot(c - a)
}

fn ear_clip(pts: &[Vec2], ring: &mut Vec<usize>, v: &[u32], out: &mut Vec<u32>) {
    let scale = pts.iter().fold(0.0f32, |m, p| m.max(p.abs().max_element())).max(1e-6);
    let eps = 1e-10 * scale * scale;
    while ring.len() > 3 {
        let n = ring.len();
        let mut clipped = false;
        for i in 0..n {
            let (ia, ib, ic) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            let (a, b, c) = (pts[ia], pts[ib], pts[ic]);
            if cross2(a, b, c) <= eps {
                continue; // reflex or degenerate corner
            }
            let blocked = ring.iter().any(|&j| {
                if j == ia || j == ib || j == ic {
                    return false;
                }
                let p = pts[j];
                cross2(a, b, p) >= 0.0 && cross2(b, c, p) >= 0.0 && cross2(c, a, p) >= 0.0
            });
            if !blocked {
                out.extend_from_slice(&[v[ia], v[ib], v[ic]]);
                ring.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            // Self-intersecting or degenerate: fan the remainder.
            for i in 1..ring.len() - 1 {
                out.extend_from_slice(&[v[ring[0]], v[ring[i]], v[ring[i + 1]]]);
            }
            return;
        }
    }
    out.extend_from_slice(&[v[ring[0]], v[ring[1]], v[ring[2]]]);
}

/// Triangulated copy of a mesh: vertex indices plus the source face of each
/// triangle (used for face highlighting and picking).
pub struct Triangulation {
    pub indices: Vec<u32>,
    pub tri_face: Vec<u32>,
}

pub fn triangulate(mesh: &Mesh) -> Triangulation {
    let mut t = Triangulation { indices: Vec::new(), tri_face: Vec::new() };
    let mut s = TriangulateScratch::default();
    triangulate_into(mesh, &mut t.indices, &mut t.tri_face, &mut s);
    t
}

pub fn triangulate_into(mesh: &Mesh, indices: &mut Vec<u32>, tri_face: &mut Vec<u32>, s: &mut TriangulateScratch) {
    indices.clear();
    tri_face.clear();
    let tris = mesh.triangle_count();
    indices.reserve(tris * 3);
    tri_face.reserve(tris);
    for f in 0..mesh.face_count() as u32 {
        let n = triangulate_face(mesh, f, indices, s);
        tri_face.extend(std::iter::repeat_n(f, n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mesh;

    #[test]
    fn concave_ngon() {
        // An "L" shape (concave hexagon), CCW.
        let p = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(1.0, 2.0, 0.0),
            Vec3::new(0.0, 2.0, 0.0),
        ];
        let m = Mesh::from_faces(p, &[[0u32, 1, 2, 3, 4, 5]]).unwrap();
        let t = triangulate(&m);
        assert_eq!(t.indices.len(), 12);
        let mut area = 0.0;
        for tri in t.indices.chunks(3) {
            let (a, b, c) = (m.position(tri[0]), m.position(tri[1]), m.position(tri[2]));
            let z = (b - a).cross(c - a).z;
            assert!(z > 0.0, "triangle must keep orientation");
            area += z * 0.5;
        }
        assert!((area - 3.0).abs() < 1e-5, "area {area}");
    }

    #[test]
    fn concave_quad_uses_other_diagonal() {
        // Dart: vertex 2 is reflex.
        let p = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 0.0),
            Vec3::new(0.5, 1.0, 0.0),
            Vec3::new(2.0, 3.0, 0.0) * Vec3::new(0.0, 1.0, 1.0),
        ];
        let m = Mesh::from_faces(p, &[[0u32, 1, 2, 3]]).unwrap();
        let t = triangulate(&m);
        for tri in t.indices.chunks(3) {
            let (a, b, c) = (m.position(tri[0]), m.position(tri[1]), m.position(tri[2]));
            assert!((b - a).cross(c - a).z > 0.0);
        }
    }
}
