//! Edge bevel (chamfer, one segment).
//!
//! Every face corner at a vertex touching a beveled edge is replaced:
//!
//! * both adjacent edges beveled: one miter vertex `M(v, f)` moving into
//!   the face so both edges are offset by the width;
//! * one adjacent edge beveled: a vertex `B(v, n)` sliding along the other
//!   (non-beveled) edge `n`, shared by both faces of `n`;
//! * neither: the corner keeps `v`, but picks up any `B` vertices the
//!   neighbouring faces created on its two edges.
//!
//! Each beveled edge then gets a strip quad, and the hole left at a vertex
//! (if any) is closed with a cap polygon found by chaining the unpaired
//! directed edges around it. A vertex no face uses any more is tombstoned.

use crate::{EditResult, OpError, VertexDriver};
use nodrix_core::math::Vec3;
use nodrix_core::BitSet;
use nodrix_geometry::Mesh;
use nodrix_topology::MeshTopology;
use std::collections::{HashMap, HashSet};

pub fn bevel_edges(mesh: &mut Mesh, edges: &[u32]) -> Result<EditResult, OpError> {
    let t = &mesh.topology;
    let mut bev = BitSet::new(t.edge_count());
    let mut vset = BitSet::new(mesh.vertex_count());
    let mut count = 0;
    let mut pivot = Vec3::ZERO;
    for &e in edges {
        if (e as usize) < t.edge_count() && !t.is_boundary_edge(e) && !bev.get(e as usize) {
            bev.insert(e as usize);
            let (a, b) = t.edge_vertices(e);
            vset.insert(a as usize);
            vset.insert(b as usize);
            pivot += (mesh.position(a) + mesh.position(b)) * 0.5;
            count += 1;
        }
    }
    if count == 0 {
        return Err(if edges.is_empty() {
            OpError::NothingSelected
        } else {
            OpError::Invalid("bevel needs interior edges (two faces each)".into())
        });
    }
    let is_bev = |h: u32| bev.get(MeshTopology::edge_of(h) as usize);

    let faces: Vec<u32> = (0..mesh.face_count() as u32)
        .filter(|&f| t.face_vertices(f).any(|v| vset.get(v as usize)))
        .collect();

    let vc = mesh.vertex_count() as u32;
    let mut added: Vec<Vec3> = Vec::new();
    let mut driver = VertexDriver::default();
    let mut limit = f32::INFINITY;
    let mut miter: HashMap<(u32, u32), u32> = HashMap::new(); // (v, face) -> M
    let mut slide: HashMap<(u32, u32), u32> = HashMap::new(); // (v, edge) -> B
    let mut group: HashMap<u32, u32> = HashMap::new(); // new vertex -> v

    // Pass 1: create the new vertices.
    for &f in &faces {
        let t = &mesh.topology;
        let hs: Vec<u32> = t.face_halfedges(f).collect();
        for i in 0..hs.len() {
            let h_out = hs[i];
            let h_in = hs[(i + hs.len() - 1) % hs.len()];
            let v = t.origin(h_out);
            if !vset.get(v as usize) {
                continue;
            }
            let pv = mesh.position(v);
            let pu = mesh.position(t.origin(h_in));
            let pw = mesh.position(t.dest(h_out));
            let (bi, bo) = (is_bev(h_in), is_bev(h_out));
            if bi && bo {
                let u1 = (pu - pv).normalize_or_zero();
                let u2 = (pw - pv).normalize_or_zero();
                let s = u1.cross(u2).length().max(0.1);
                let dir = (u1 + u2) / s;
                let nv = vc + added.len() as u32;
                added.push(pv);
                driver.push(nv, pv, dir);
                miter.insert((v, f), nv);
                group.insert(nv, v);
                let reach = (pu - pv).length().min((pw - pv).length()) * 0.5;
                // M projects onto each edge at t * cot(theta / 2).
                limit = limit.min(reach / u1.dot(dir).max(1e-3));
            } else if bi || bo {
                let (n, x) = if bi { (h_out, t.dest(h_out)) } else { (h_in, t.origin(h_in)) };
                let e = MeshTopology::edge_of(n);
                if !slide.contains_key(&(v, e)) {
                    let px = mesh.position(x);
                    let len = (px - pv).length();
                    let nv = vc + added.len() as u32;
                added.push(pv);
                    driver.push(nv, pv, (px - pv).normalize_or_zero());
                    slide.insert((v, e), nv);
                    group.insert(nv, v);
                    // Share the edge with a slide vertex from the other end.
                    let share = if vset.get(x as usize) { 0.5 } else { 1.0 };
                    limit = limit.min(len * share);
                }
            }
        }
    }

    // Pass 2: rebuild the faces, remembering each corner's replacement.
    let mut corner: HashMap<u32, (u32, u32)> = HashMap::new(); // h_out -> (first, last)
    let mut new_faces: Vec<(Vec<u32>, u16)> = Vec::new();
    let mut group_mat: HashMap<u32, u16> = HashMap::new();
    for &f in &faces {
        let t = &mesh.topology;
        let mat = mesh.face_material(f);
        let hs: Vec<u32> = t.face_halfedges(f).collect();
        let mut lp = Vec::with_capacity(hs.len() + 4);
        for i in 0..hs.len() {
            let h_out = hs[i];
            let h_in = hs[(i + hs.len() - 1) % hs.len()];
            let v = t.origin(h_out);
            let start = lp.len();
            if !vset.get(v as usize) {
                lp.push(v);
            } else {
                group_mat.entry(v).or_insert(mat);
                let (bi, bo) = (is_bev(h_in), is_bev(h_out));
                let s_in = slide.get(&(v, MeshTopology::edge_of(h_in))).copied();
                let s_out = slide.get(&(v, MeshTopology::edge_of(h_out))).copied();
                if bi && bo {
                    lp.push(miter[&(v, f)]);
                } else if bi {
                    lp.push(s_out.unwrap());
                } else if bo {
                    lp.push(s_in.unwrap());
                } else {
                    let a = s_in.unwrap_or(v);
                    let b = s_out.unwrap_or(v);
                    lp.push(a);
                    if b != a {
                        lp.push(b);
                    }
                }
            }
            corner.insert(h_out, (lp[start], lp[lp.len() - 1]));
        }
        new_faces.push((lp, mat));
    }

    // Strips, one per beveled edge.
    let t = &mesh.topology;
    for e in bev.iter_ones() {
        let h = 2 * e as u32;
        let tw = h ^ 1;
        let strip = vec![corner[&t.next(h)].0, corner[&h].1, corner[&t.next(tw)].0, corner[&tw].1];
        let mat = mesh.face_material(t.face(h));
        new_faces.push((strip, mat));
    }

    // Caps: closed chains of unpaired directed edges around one vertex.
    let mut directed: HashSet<(u32, u32)> = HashSet::new();
    for (lp, _) in &new_faces {
        for i in 0..lp.len() {
            directed.insert((lp[i], lp[(i + 1) % lp.len()]));
        }
    }
    let group_of = |x: u32| group.get(&x).copied().or(if vset.get(x as usize) { Some(x) } else { None });
    let mut next_of: HashMap<u32, u32> = HashMap::new();
    for &(a, b) in &directed {
        if !directed.contains(&(b, a)) {
            if let (Some(ga), Some(gb)) = (group_of(a), group_of(b)) {
                if ga == gb {
                    next_of.insert(a, b);
                }
            }
        }
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut starts: Vec<u32> = next_of.keys().copied().collect();
    starts.sort_unstable();
    let mut caps = 0;
    for s in starts {
        if seen.contains(&s) {
            continue;
        }
        let mut chain = vec![s];
        let mut cur = s;
        let closed = loop {
            seen.insert(cur);
            match next_of.get(&cur) {
                Some(&n) if n == s => break true,
                Some(&n) if !seen.contains(&n) => {
                    chain.push(n);
                    cur = n;
                }
                _ => break false,
            }
        };
        if closed && chain.len() >= 3 {
            chain.reverse();
            let mat = group_mat.get(&group_of(s).unwrap()).copied().unwrap_or(0);
            new_faces.push((chain, mat));
            caps += 1;
        }
    }

    let mut edit = mesh.begin_edit();
    for p in &added {
        edit.add_vertex(*p);
    }
    // Tombstone original vertices no new face uses.
    let mut used: HashSet<u32> = HashSet::new();
    for (lp, _) in &new_faces {
        used.extend(lp.iter().copied());
    }
    for v in vset.iter_ones() {
        if !used.contains(&(v as u32)) {
            edit.remove_vertex(v as u32);
        }
    }
    for &f in &faces {
        edit.remove_face(f);
    }
    for (lp, mat) in &new_faces {
        edit.add_face(lp, *mat);
    }
    let patch = edit.commit()?;
    driver.range = Some((0.0, (limit * 0.98).max(1e-6)));
    Ok(EditResult {
        message: format!("Bevel {} edge(s), {} cap(s)", count, caps),
        select_verts: driver.verts.clone(),
        driver: Some(driver),
        axis: Vec3::Z,
        pivot: pivot / count as f32,
        patch,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, grid};

    fn cube_edge(m: &Mesh, a: u32, b: u32) -> u32 {
        MeshTopology::edge_of(m.topology.find_halfedge(a, b).unwrap())
    }

    #[test]
    fn one_cube_edge() {
        let mut m = cube(2.0);
        let e = cube_edge(&m, 0, 1);
        let r = bevel_edges(&mut m, &[e]).unwrap();
        let d = r.driver.as_ref().unwrap();
        d.apply(&mut m, d.clamp(0.3));
        let rep = m.validate().unwrap();
        assert_eq!(m.face_count(), 7);
        assert_eq!(m.live_vertex_count(), 10);
        assert_eq!(rep.topology.boundary_edges, 0);
    }

    #[test]
    fn all_cube_edges() {
        let mut m = cube(2.0);
        let before = m.topology.face_loops();
        let all: Vec<u32> = (0..m.edge_count() as u32).collect();
        let r = bevel_edges(&mut m, &all).unwrap();
        let d = r.driver.as_ref().unwrap();
        assert!((d.range.unwrap().1 - 0.98).abs() < 1e-4, "{:?}", d.range);
        d.apply(&mut m, 0.2);
        let rep = m.validate().unwrap();
        assert_eq!(m.face_count(), 26);
        assert_eq!(m.live_vertex_count(), 24);
        assert_eq!(rep.topology.boundary_edges, 0);
        m.revert_patch(&r.patch).unwrap();
        assert_eq!(m.topology.face_loops(), before);
    }

    #[test]
    fn grid_interior_edge_gets_end_caps() {
        let mut m = grid(4, 4, 4.0);
        let e = (0..m.edge_count() as u32)
            .find(|&e| {
                let (a, b) = m.topology.edge_vertices(e);
                let int = |v: u32| m.topology.vertex_outgoing(v).count() == 4;
                int(a) && int(b)
            })
            .unwrap();
        let r = bevel_edges(&mut m, &[e]).unwrap();
        r.driver.as_ref().unwrap().apply(&mut m, 0.2);
        m.validate().unwrap();
        assert!(r.message.contains("2 cap"), "{}", r.message);
    }

    #[test]
    fn boundary_edge_rejected() {
        let mut m = grid(2, 2, 2.0);
        let e = (0..m.edge_count() as u32).find(|&e| m.topology.is_boundary_edge(e)).unwrap();
        assert!(bevel_edges(&mut m, &[e]).is_err());
    }
}
