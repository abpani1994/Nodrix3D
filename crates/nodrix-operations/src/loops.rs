//! Edge loops and face loops (Alt+click selection).
//!
//! An edge loop continues straight through every vertex with exactly four
//! edges ("regular" quad-grid vertices) and stops at poles (3, 5+ edges),
//! at the mesh boundary, or when it closes on itself.

use crate::loopcut;
use nodrix_geometry::Mesh;

fn regular(mesh: &Mesh, v: u32) -> bool {
    let t = &mesh.topology;
    let mut n = 0;
    for h in t.vertex_outgoing(v) {
        if t.is_boundary_edge(h >> 1) {
            return false;
        }
        n += 1;
    }
    n == 4
}

/// Walk from half-edge `h` through its destination, collecting edges.
/// Returns true if the walk came back to `start_edge` (closed loop).
fn walk(mesh: &Mesh, mut h: u32, start_edge: u32, out: &mut Vec<u32>, seen: &mut std::collections::HashSet<u32>) -> bool {
    let t = &mesh.topology;
    loop {
        let v = t.dest(h);
        if !regular(mesh, v) {
            return false;
        }
        // Outgoing edges at v in order: back, side, forward, side.
        let side = t.next(h);
        let forward = t.next(side ^ 1);
        let e = forward >> 1;
        if e == start_edge {
            return true;
        }
        if !seen.insert(e) {
            return false;
        }
        out.push(e);
        h = forward;
    }
}

/// All edges of the loop through edge `e` (including `e`).
pub fn edge_loop(mesh: &Mesh, e: u32) -> Vec<u32> {
    if e as usize >= mesh.topology.edge_count() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::from([e]);
    let mut out = vec![e];
    let closed = walk(mesh, e * 2, e, &mut out, &mut seen);
    if !closed {
        walk(mesh, e * 2 + 1, e, &mut out, &mut seen);
    }
    out
}

/// Vertices of the loop through edge `e`.
pub fn edge_loop_vertices(mesh: &Mesh, e: u32) -> Vec<u32> {
    let mut vs: Vec<u32> = edge_loop(mesh, e)
        .into_iter()
        .flat_map(|e| {
            let (a, b) = mesh.topology.edge_vertices(e);
            [a, b]
        })
        .collect();
    vs.sort_unstable();
    vs.dedup();
    vs
}

/// The ring of quads crossed by edge `e`'s ring (a face loop): the faces a
/// loop cut through `e` would split.
pub fn face_loop(mesh: &Mesh, e: u32) -> Vec<u32> {
    if e as usize >= mesh.topology.edge_count() {
        return Vec::new();
    }
    let ring = loopcut::edge_ring(mesh, e * 2);
    let mut faces: Vec<u32> = ring.quads.keys().copied().collect();
    faces.sort_unstable();
    faces
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives;

    fn edge_between(m: &Mesh, a: nodrix_core::math::Vec3, b: nodrix_core::math::Vec3) -> u32 {
        let t = &m.topology;
        (0..t.edge_count() as u32)
            .find(|&e| {
                let (x, y) = t.edge_vertices(e);
                let (px, py) = (m.position(x), m.position(y));
                (px.distance(a) < 1e-4 && py.distance(b) < 1e-4) || (px.distance(b) < 1e-4 && py.distance(a) < 1e-4)
            })
            .unwrap()
    }

    #[test]
    fn uv_sphere_ring_is_closed() {
        // Equator-adjacent ring of a UV sphere: every vertex has valence 4.
        let m = primitives::uv_sphere(16, 8, 1.0);
        let t = &m.topology;
        let e = (0..t.edge_count() as u32)
            .find(|&e| {
                let (a, b) = t.edge_vertices(e);
                m.position(a).z.abs() < 1e-4 && m.position(b).z.abs() < 1e-4
            })
            .expect("equator edge");
        let lp = edge_loop(&m, e);
        assert_eq!(lp.len(), 16);
        assert!(lp.iter().all(|&e| {
            let (a, b) = t.edge_vertices(e);
            m.position(a).z.abs() < 1e-4 && m.position(b).z.abs() < 1e-4
        }));
        assert_eq!(edge_loop_vertices(&m, e).len(), 16);
    }

    #[test]
    fn grid_loop_stops_at_boundary() {
        // 4x4 grid: interior row edges run between boundary vertices.
        let m = primitives::grid(4, 4, 4.0);
        let e = edge_between(&m, nodrix_core::math::Vec3::new(-1.0, 0.0, 0.0), nodrix_core::math::Vec3::new(0.0, 0.0, 0.0));
        let lp = edge_loop(&m, e);
        assert_eq!(lp.len(), 4, "row of 4 edges from side to side");
    }

    #[test]
    fn cube_loop_stops_at_poles_and_face_loop_wraps() {
        let m = primitives::cube(2.0);
        // Cube corners have valence 3: the loop is just the edge itself.
        assert_eq!(edge_loop(&m, 0).len(), 1);
        // The face loop around a cube edge's ring is 4 side faces.
        assert_eq!(face_loop(&m, 0).len(), 4);
    }
}
