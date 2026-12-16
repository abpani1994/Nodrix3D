//! Loop cut: split an edge ring of quads with N parallel edge loops.
//!
//! Starting from a seed edge the ring is walked through quads in both
//! directions (opposite edge = `next(next(h))`). The walk stops at
//! boundaries, non-quads and when it closes on itself. Ring quads are split
//! into strips; terminal faces (n-gons, triangles) just get the new points
//! inserted along the cut edge so the mesh stays watertight.
//!
//! Every cut edge remembers which of its endpoints lies on the seed's
//! origin side ("ring origin"), so a single slide parameter moves the whole
//! loop consistently.

use crate::{EditResult, OpError, VertexDriver};
use nodrix_core::INVALID;
use nodrix_geometry::Mesh;
use nodrix_topology::MeshTopology;
use std::collections::HashMap;

/// The edge ring through `seed` (a half-edge): cut edges with their ring
/// origin vertex, and the quads to split with their entry half-edge.
pub struct EdgeRing {
    pub cut: HashMap<u32, u32>,
    pub order: Vec<u32>,
    pub quads: HashMap<u32, u32>,
    pub closed: bool,
}

pub fn edge_ring(mesh: &Mesh, seed: u32) -> EdgeRing {
    let t = &mesh.topology;
    let mut ring = EdgeRing { cut: HashMap::new(), order: Vec::new(), quads: HashMap::new(), closed: false };
    let ro0 = t.origin(seed);
    ring.cut.insert(MeshTopology::edge_of(seed), ro0);
    ring.order.push(MeshTopology::edge_of(seed));
    for start in [seed, MeshTopology::twin(seed)] {
        let mut h = start;
        let mut ro = ro0;
        loop {
            let f = t.face(h);
            if f == INVALID || t.face_degree(f) != 4 || ring.quads.contains_key(&f) {
                break;
            }
            let o = t.next(t.next(h));
            let ro_o = if ro == t.origin(h) { t.dest(o) } else { t.origin(o) };
            ring.quads.insert(f, h);
            let e = MeshTopology::edge_of(o);
            if ring.cut.contains_key(&e) {
                ring.closed = true;
                break;
            }
            ring.cut.insert(e, ro_o);
            ring.order.push(e);
            h = MeshTopology::twin(o);
            ro = ro_o;
        }
    }
    ring
}

/// Insert `cuts` edge loops across the ring through half-edge `seed`.
///
/// The returned driver slides the loops along the ring: `t = 0.5` is the
/// even spacing, `0` / `1` push them toward either side.
pub fn loop_cut(mesh: &mut Mesh, seed: u32, cuts: u32) -> Result<EditResult, OpError> {
    if seed as usize >= mesh.topology.halfedge_count() {
        return Err(OpError::Invalid("no edge under the cursor".into()));
    }
    let cuts = cuts.clamp(1, 64) as usize;
    let ring = edge_ring(mesh, seed);
    if ring.quads.is_empty() {
        return Err(OpError::Invalid("loop cut needs a quad next to the edge".into()));
    }
    let t = &mesh.topology;

    // Faces to rebuild: everything that touches a cut edge.
    let mut faces: Vec<u32> = Vec::new();
    for &e in &ring.order {
        let (a, b) = t.edge_faces(e);
        for f in [a, b] {
            if f != INVALID && !faces.contains(&f) {
                faces.push(f);
            }
        }
    }

    let mut edit = mesh.begin_edit();
    let mut driver = VertexDriver { range: Some((0.02, 0.98)), ..Default::default() };
    let n1 = (cuts + 1) as f32;
    // points[e] = new vertices ordered from the ring origin outward.
    let mut points: HashMap<u32, (u32, Vec<u32>)> = HashMap::new();
    for &e in &ring.order {
        let ro = ring.cut[&e];
        let (a, b) = edit.mesh().topology.edge_vertices(e);
        let other = if a == ro { b } else { a };
        let p0 = edit.mesh().position(ro);
        let d = edit.mesh().position(other) - p0;
        let mut vs = Vec::with_capacity(cuts);
        for k in 1..=cuts {
            let nv = edit.add_vertex(p0 + d * (k as f32 / n1));
            // pos_k(t) = p0 + d * (k - 1 + 2t) / (N + 1): even at t = 0.5.
            driver.push(nv, p0 + d * ((k - 1) as f32 / n1), d * (2.0 / n1));
            vs.push(nv);
        }
        points.insert(e, (ro, vs));
    }

    // Points on half-edge h ordered from origin(h) to dest(h).
    let along = |t: &MeshTopology, h: u32| -> Option<Vec<u32>> {
        let (ro, vs) = points.get(&MeshTopology::edge_of(h))?;
        let mut v = vs.clone();
        if *ro != t.origin(h) {
            v.reverse();
        }
        Some(v)
    };

    let mut new_faces: Vec<(Vec<u32>, u16)> = Vec::new();
    for &f in &faces {
        let t = &edit.mesh().topology;
        let mat = edit.mesh().face_material(f);
        let hs: Vec<u32> = t.face_halfedges(f).collect();
        let cut_count = hs.iter().filter(|&&h| points.contains_key(&MeshTopology::edge_of(h))).count();
        match ring.quads.get(&f) {
            Some(&h) if cut_count == 2 => {
                let o = t.next(t.next(h));
                let (p0, p1, p2, p3) = (t.origin(h), t.dest(h), t.origin(o), t.dest(o));
                let bottom = along(t, h).unwrap(); // p0 -> p1
                let mut top = along(t, o).unwrap(); // p2 -> p3
                top.reverse(); // now p3 -> p2, parallel to bottom
                new_faces.push((vec![p0, bottom[0], top[0], p3], mat));
                for k in 0..cuts - 1 {
                    new_faces.push((vec![bottom[k], bottom[k + 1], top[k + 1], top[k]], mat));
                }
                new_faces.push((vec![bottom[cuts - 1], p1, p2, top[cuts - 1]], mat));
            }
            _ => {
                let mut lp = Vec::with_capacity(hs.len() + cut_count * cuts);
                for &h in &hs {
                    lp.push(t.origin(h));
                    if let Some(v) = along(t, h) {
                        lp.extend(v);
                    }
                }
                new_faces.push((lp, mat));
            }
        }
    }
    for &f in &faces {
        edit.remove_face(f);
    }
    for (lp, mat) in &new_faces {
        edit.add_face(lp, *mat);
    }

    let seed_e = MeshTopology::edge_of(seed);
    let (ro, _) = &points[&seed_e];
    let (a, b) = edit.mesh().topology.edge_vertices(seed_e);
    let other = if a == *ro { b } else { a };
    let pivot = edit.mesh().position(*ro);
    let axis = edit.mesh().position(other) - pivot;
    let patch = edit.commit()?;
    Ok(EditResult {
        message: format!(
            "Loop cut: {} loop(s) across {} edges{}",
            cuts,
            ring.order.len(),
            if ring.closed { "" } else { " (open ring)" }
        ),
        select_verts: driver.verts.clone(),
        driver: Some(driver),
        axis,
        pivot,
        patch,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, cylinder, grid};

    #[test]
    fn cube_ring_closes() {
        let mut m = cube(2.0);
        let h = m.topology.find_halfedge(0, 1).unwrap();
        let r = loop_cut(&mut m, h, 1).unwrap();
        r.driver.as_ref().unwrap().apply(&mut m, 0.5);
        let rep = m.validate().unwrap();
        assert_eq!(rep.topology.boundary_edges, 0);
        assert_eq!(m.face_count(), 10);
        assert_eq!(m.live_vertex_count(), 12);
        for &v in &r.select_verts {
            let p = m.position(v);
            let d = m.position(0).lerp(m.position(1), 0.5);
            let on_axis = (p - d).dot((m.position(1) - m.position(0)).normalize());
            assert!(on_axis.abs() < 1e-5);
        }
    }

    #[test]
    fn multi_cut_and_undo() {
        let mut m = cube(2.0);
        let before = m.topology.face_loops();
        let h = m.topology.find_halfedge(0, 1).unwrap();
        let r = loop_cut(&mut m, h, 3).unwrap();
        m.validate().unwrap();
        assert_eq!(m.face_count(), 6 - 4 + 16);
        m.revert_patch(&r.patch).unwrap();
        assert_eq!(m.topology.face_loops(), before);
    }

    #[test]
    fn open_ring_on_grid() {
        let mut m = grid(3, 3, 3.0);
        let e = (0..m.topology.halfedge_count() as u32)
            .find(|&h| !m.topology.is_boundary_edge(MeshTopology::edge_of(h)))
            .unwrap();
        let r = loop_cut(&mut m, e, 1).unwrap();
        let rep = m.validate().unwrap();
        assert_eq!(m.face_count(), 12);
        assert!(r.message.contains("open"));
        assert!(rep.topology.boundary_edges > 0);
    }

    #[test]
    fn terminates_at_ngon_cap() {
        // A vertical side edge of a cylinder: ring runs around the sides.
        let mut m = cylinder(8, 1.0, 2.0);
        let fc = m.face_count();
        let cap = fc as u32 - 1;
        let side_h = (0..m.topology.halfedge_count() as u32)
            .find(|&h| {
                let t = &m.topology;
                let (a, b) = t.edge_faces(MeshTopology::edge_of(h));
                a != cap && b != cap && a != cap - 1 && b != cap - 1 && a != INVALID
            })
            .unwrap();
        let r = loop_cut(&mut m, side_h, 1).unwrap();
        m.validate().unwrap();
        assert!(m.face_count() > fc);
        assert!(!r.select_verts.is_empty());
    }
}
